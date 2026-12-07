//! Wykonawca: wykonuje plan na plikach z danymi.
//!
//! `SELECT` czyta wybrane kolumny ze wszystkich plików migawki tabeli; wynik trzymamy w pamięci.
//! `COPY` jest atomowy: wiersze trafiają do nowego pliku `.bgs`, który jest dołączany do tabeli
//! dopiero po zapisaniu całości. Przy błędzie plik jest kasowany, a tabela zostaje bez zmian.

use std::fs::{self, File};
use std::path::Path;

use crate::error::{DbError, Problem};
use crate::metastore::Metastore;
use crate::planner::{CopyPlan, Plan, SelectPlan};
use crate::storage::reader::FileReader;
use crate::storage::types::{BATCH_SIZE, Batch, Column, ColumnType, Schema};
use crate::storage::writer::FileWriter;

/// Wykonuje plan. Wynik to dane `SELECT` (dla `COPY` – `None`), błąd to lista problemów
/// dla `GET /error/{queryId}`.
pub fn execute(metastore: &Metastore, plan: &Plan) -> Result<Option<Vec<Batch>>, Vec<Problem>> {
    match plan {
        Plan::Copy(p) => match execute_copy(metastore, p) {
            Ok(()) => Ok(None),
            Err(e) => Err(problems(e)),
        },
        Plan::Select(p) => match execute_select(p) {
            Ok(batches) => Ok(Some(batches)),
            Err(e) => Err(problems(e)),
        },
    }
}

/// Zamiana błędu bazy na listę problemów.
fn problems(e: DbError) -> Vec<Problem> {
    match e {
        DbError::BadRequest(p) => p,
        DbError::Storage(e) => vec![Problem::new("Data file error", Some(&e.to_string()))],
        DbError::Io(e) => vec![Problem::new("I/O error", Some(&e.to_string()))],
        other => vec![Problem::new("Internal error", Some(&other.to_string()))],
    }
}

// ---------------------------------------------------------------------------------------------
// SELECT
// ---------------------------------------------------------------------------------------------

/// Czyta wszystkie grupy wierszy ze wszystkich plików migawki, tylko kolumny z planu.
fn execute_select(plan: &SelectPlan) -> crate::error::Result<Vec<Batch>> {
    let mut batches = Vec::new();
    for file in &plan.table.files {
        let reader = FileReader::open(file.path())?;
        for i in 0..reader.num_row_groups() {
            batches.push(reader.read_row_group(i, &plan.columns)?);
        }
    }
    Ok(batches)
}

// ---------------------------------------------------------------------------------------------
// COPY
// ---------------------------------------------------------------------------------------------

fn execute_copy(metastore: &Metastore, plan: &CopyPlan) -> crate::error::Result<()> {
    let mut reader = match csv::ReaderBuilder::new()
        .has_headers(plan.has_header)
        .flexible(true) // liczbę pól sprawdzamy sami, żeby podać czytelny błąd
        .from_path(&plan.csv_path)
    {
        Ok(r) => r,
        Err(e) => return Err(bad("Cannot open CSV file", &format!("{}: {}", plan.csv_path.display(), e))),
    };

    let path = metastore.new_data_file(&plan.table_id)?;
    match write_rows(&mut reader, plan, &path) {
        Ok(0) => Ok(()), // pusty CSV: nie ma czego dołączać
        Ok(_) => {
            let added = sync(&path).and_then(|_| metastore.add_file(&plan.table_id, &path));
            if added.is_err() {
                let _ = fs::remove_file(&path);
            }
            added
        }
        Err(e) => {
            let _ = fs::remove_file(&path);
            Err(e)
        }
    }
}

/// Przepisuje wiersze CSV do pliku `path` paczkami po `BATCH_SIZE`. Zwraca liczbę wierszy;
/// dla pustego CSV pliku nie tworzy.
fn write_rows(reader: &mut csv::Reader<File>, plan: &CopyPlan, path: &Path) -> crate::error::Result<usize> {
    let mut writer: Option<FileWriter> = None;
    let mut builders = new_builders(&plan.schema);
    let mut rows_in_batch = 0;
    let mut total = 0;

    let mut record = csv::StringRecord::new();
    loop {
        match reader.read_record(&mut record) {
            Ok(true) => {}
            Ok(false) => break,
            Err(e) => return Err(bad("Invalid CSV", &e.to_string())),
        }
        let line = record.position().map(|p| p.line()).unwrap_or(0);
        check_field_count(plan, record.len(), line)?;

        for (i, &target) in plan.mapping.iter().enumerate() {
            let column = &plan.schema.columns[target];
            if let Err(error) = builders[target].push(&record[i]) {
                let context = format!("line {}, column '{}': {}", line, column.name, &record[i]);
                return Err(bad(&error, &context));
            }
        }
        rows_in_batch += 1;
        total += 1;

        if rows_in_batch == BATCH_SIZE {
            let w = open_writer(&mut writer, path, &plan.schema)?;
            flush(w, &plan.schema, &mut builders)?;
            rows_in_batch = 0;
        }
    }

    if rows_in_batch > 0 {
        let w = open_writer(&mut writer, path, &plan.schema)?;
        flush(w, &plan.schema, &mut builders)?;
    }
    if let Some(w) = writer {
        w.finish()?;
    }
    Ok(total)
}

fn check_field_count(plan: &CopyPlan, fields: usize, line: u64) -> crate::error::Result<()> {
    let expected = plan.mapping.len();
    let wrong = if plan.exact_column_count { fields != expected } else { fields < expected };
    if wrong {
        let error = if plan.exact_column_count {
            format!("Expected {} fields, got {}", expected, fields)
        } else {
            format!("Expected at least {} fields, got {}", expected, fields)
        };
        return Err(bad(&error, &format!("line {}", line)));
    }
    Ok(())
}

/// Tworzy plik przy pierwszej paczce – dzięki temu pusty CSV nie zostawia pliku.
fn open_writer<'a>(
    writer: &'a mut Option<FileWriter>,
    path: &Path,
    schema: &Schema,
) -> crate::error::Result<&'a mut FileWriter> {
    if writer.is_none() {
        *writer = Some(FileWriter::create(path, schema.clone())?);
    }
    match writer {
        Some(w) => Ok(w),
        None => Err(DbError::Internal("writer was not created".to_string())),
    }
}

/// Zapisuje zebrane wartości jako jedną grupę wierszy i opróżnia kolumny.
fn flush(writer: &mut FileWriter, schema: &Schema, builders: &mut Vec<Builder>) -> crate::error::Result<()> {
    let full = std::mem::replace(builders, new_builders(schema));
    let mut columns = Vec::new();
    for b in full {
        columns.push(b.into_column());
    }
    writer.write_batch(&Batch::new(schema, columns)?)?;
    Ok(())
}

/// Zapis pliku i jego wpisu w katalogu na dysk – po awarii dołączony plik na pewno istnieje.
fn sync(path: &Path) -> crate::error::Result<()> {
    File::open(path)?.sync_all()?;
    if let Some(dir) = path.parent() {
        File::open(dir)?.sync_all()?;
    }
    Ok(())
}

fn bad(error: &str, context: &str) -> DbError {
    DbError::BadRequest(vec![Problem::new(error, Some(context))])
}

// ---------------------------------------------------------------------------------------------
// Budowanie kolumn z pól CSV
// ---------------------------------------------------------------------------------------------

/// Wartości jednej kolumny bieżącej paczki.
enum Builder {
    Int64(Vec<i64>),
    Bool(Vec<bool>),
    Varchar { offsets: Vec<u64>, data: Vec<u8> },
}

fn new_builders(schema: &Schema) -> Vec<Builder> {
    let mut builders = Vec::new();
    for c in &schema.columns {
        builders.push(match c.ty {
            ColumnType::Int64 => Builder::Int64(Vec::new()),
            ColumnType::Bool => Builder::Bool(Vec::new()),
            ColumnType::Varchar => Builder::Varchar { offsets: vec![0], data: Vec::new() },
        });
    }
    builders
}

impl Builder {
    /// Dopisuje wartość z pola CSV; błąd to opis problemu.
    fn push(&mut self, field: &str) -> Result<(), String> {
        match self {
            Builder::Int64(values) => match field.trim().parse::<i64>() {
                Ok(v) => values.push(v),
                Err(_) => return Err("Value is not a valid INT64".to_string()),
            },
            Builder::Bool(values) => match field {
                "true" => values.push(true),
                "false" => values.push(false),
                _ => return Err("Value is not a valid BOOLEAN".to_string()),
            },
            Builder::Varchar { offsets, data } => {
                data.extend_from_slice(field.as_bytes());
                offsets.push(data.len() as u64);
            }
        }
        Ok(())
    }

    fn into_column(self) -> Column {
        match self {
            Builder::Int64(v) => Column::Int64(v),
            Builder::Bool(v) => Column::Bool(v),
            Builder::Varchar { offsets, data } => Column::Varchar { offsets, data },
        }
    }
}
