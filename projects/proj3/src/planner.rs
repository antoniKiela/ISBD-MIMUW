//! Planista: sprawdza zapytanie na podstawie metastore i zamienia nazwy tabel i kolumn na indeksy
//! dla wykonawcy. Nie otwiera żadnych plików.

use std::path::PathBuf;

use crate::error::{DbError, Problem, Result};
use crate::metastore::{Metastore, TableSnapshot};
use crate::model::{CopyQuery, QueryDefinition, SelectQuery};
use crate::storage::types::Schema;

/// Plan wykonania zapytania.
#[derive(Debug)]
pub enum Plan {
    Copy(CopyPlan),
    Select(SelectPlan),
}

/// Plan `COPY`.
#[derive(Debug)]
pub struct CopyPlan {
    pub table_id: String,
    pub schema: Schema,
    pub csv_path: PathBuf,
    pub has_header: bool,
    /// Kolumna CSV nr i trafia do kolumny tabeli nr `mapping[i]`.
    pub mapping: Vec<usize>,
    /// `true` – CSV ma mieć dokładnie `mapping.len()` kolumn; `false` – nadmiarowe są pomijane.
    pub exact_column_count: bool,
}

/// Plan `SELECT`.
#[derive(Debug)]
pub struct SelectPlan {
    pub table: TableSnapshot,
    /// Indeksy kolumn tabeli w kolejności z zapytania.
    pub columns: Vec<usize>,
}

/// Zwraca plan albo `BadRequest` ze wszystkimi problemami naraz.
pub fn plan(metastore: &Metastore, definition: &QueryDefinition) -> Result<Plan> {
    match definition {
        QueryDefinition::Copy(q) => Ok(Plan::Copy(plan_copy(metastore, q)?)),
        QueryDefinition::Select(q) => Ok(Plan::Select(plan_select(metastore, q)?)),
    }
}

// ---------------------------------------------------------------------------------------------
// COPY
// ---------------------------------------------------------------------------------------------

fn plan_copy(metastore: &Metastore, q: &CopyQuery) -> Result<CopyPlan> {
    let mut problems = Vec::new();
    if q.source_filepath.is_empty() {
        problems.push(Problem::new("Source file path must not be empty", None));
    }

    let table = match metastore.find_table(&q.destination_table_name) {
        Some(t) => t,
        None => {
            problems.push(Problem::new("Table does not exist", Some(&q.destination_table_name)));
            return Err(DbError::BadRequest(problems));
        }
    };
    let columns = &table.schema.columns;

    let mut mapping = Vec::new();
    match &q.destination_columns {
        None => {
            for i in 0..columns.len() {
                mapping.push(i);
            }
        }
        Some(names) => {
            // Każda kolumna tabeli musi być wskazana dokładnie raz (brak NULL-i).
            let mut used = vec![0; columns.len()];
            for name in names {
                match column_index(&table.schema, name) {
                    Some(i) => {
                        used[i] += 1;
                        if used[i] == 2 {
                            problems.push(Problem::new("Column listed more than once in destinationColumns", Some(name)));
                        }
                        mapping.push(i);
                    }
                    None => problems.push(Problem::new("Unknown column in destinationColumns", Some(name))),
                }
            }
            for i in 0..columns.len() {
                if used[i] == 0 {
                    problems.push(Problem::new(
                        "Table column is missing in destinationColumns (NULL values are not supported)",
                        Some(&columns[i].name),
                    ));
                }
            }
        }
    }

    if !problems.is_empty() {
        return Err(DbError::BadRequest(problems));
    }
    Ok(CopyPlan {
        table_id: table.id.clone(),
        schema: table.schema.clone(),
        csv_path: PathBuf::from(&q.source_filepath),
        has_header: q.does_csv_contain_header,
        mapping,
        exact_column_count: q.destination_columns.is_none(),
    })
}

// ---------------------------------------------------------------------------------------------
// SELECT
// ---------------------------------------------------------------------------------------------

fn plan_select(metastore: &Metastore, q: &SelectQuery) -> Result<SelectPlan> {
    let mut problems = Vec::new();
    if q.where_clause.is_some() {
        problems.push(Problem::new("WHERE clause is not supported", None));
    }
    if q.order_by_clause.is_some() {
        problems.push(Problem::new("ORDER BY clause is not supported", None));
    }
    if q.limit_clause.is_some() {
        problems.push(Problem::new("LIMIT clause is not supported", None));
    }
    if q.column_clauses.is_empty() {
        problems.push(Problem::new("SELECT must contain at least one column", None));
    }

    let mut references = Vec::new(); // (tabela, kolumna)
    for (i, clause) in q.column_clauses.iter().enumerate() {
        match column_reference(clause) {
            Some(r) => references.push(r),
            None => problems.push(Problem::new(
                "Only column references ({tableName, columnName}) are supported",
                Some(&format!("columnClauses[{}]", i)),
            )),
        }
    }

    let mut table_name: Option<String> = None;
    for (t, _) in &references {
        match &table_name {
            None => table_name = Some(t.clone()),
            Some(first) => {
                if first != t {
                    problems.push(Problem::new("All columns must come from the same table", Some(t)));
                }
            }
        }
    }
    if !problems.is_empty() {
        return Err(DbError::BadRequest(problems));
    }

    let name = table_name.unwrap_or_default();
    let table = match metastore.find_table(&name) {
        Some(t) => t,
        None => return Err(DbError::BadRequest(vec![Problem::new("Table does not exist", Some(&name))])),
    };

    let mut columns = Vec::new();
    for (_, column) in &references {
        match column_index(&table.schema, column) {
            Some(i) => columns.push(i),
            None => problems.push(Problem::new("Column does not exist", Some(&format!("{}.{}", name, column)))),
        }
    }
    if !problems.is_empty() {
        return Err(DbError::BadRequest(problems));
    }
    Ok(SelectPlan { table, columns })
}

/// `{"tableName": "t", "columnName": "c"}` → `Some(("t", "c"))`; każdy inny JSON → `None`.
fn column_reference(clause: &serde_json::Value) -> Option<(String, String)> {
    let object = clause.as_object()?;
    if object.len() != 2 {
        return None;
    }
    let table = object.get("tableName")?.as_str()?;
    let column = object.get("columnName")?.as_str()?;
    Some((table.to_string(), column.to_string()))
}

fn column_index(schema: &Schema, name: &str) -> Option<usize> {
    for (i, c) in schema.columns.iter().enumerate() {
        if c.name == name {
            return Some(i);
        }
    }
    None
}
