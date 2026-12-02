//! Metastore – logiczna struktura bazy: tabele → kolumny → pliki .bgs z danymi.
//!
//! Na dysku (katalog danych):
//!   metastore.json              – lista tabel (id, nazwa, kolumny, nazwy plików); zapisywany atomowo
//!   tables/<id_tabeli>/<x>.bgs  – pliki z danymi tabeli (każdy COPY = nowy plik)
//!
//! Gwarancje:
//! - stan metastore przetrwa restart (zapis do metastore.json po każdej zmianie, przez plik tymczasowy + rename),
//! - plik z danymi jest widoczny dla zapytań dopiero po `add_file` (atomowy COPY),
//! - usunięcie tabeli działa od razu dla nowych zapytań, ale pliki są kasowane z dysku dopiero, gdy
//!   żadne trwające zapytanie już ich nie używa (licznik referencji `Arc` + `impl Drop` w `DataFile`),
//! - przy starcie kasujemy pliki i katalogi, o których metastore nie wie (resztki po przerwanym COPY
//!   albo po usuniętej tabeli).

use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

use crate::error::{DbError, Problem, Result};
use crate::storage::types::{ColumnDef, ColumnType, Schema};

const METASTORE_FILE: &str = "metastore.json";
const METASTORE_TMP: &str = "metastore.json.tmp";
const TABLES_DIR: &str = "tables";

/// Nazwa typu kolumny w interfejsie REST i w metastore.json.
pub fn type_name(ty: ColumnType) -> &'static str {
    match ty {
        ColumnType::Int64 => "INT64",
        ColumnType::Varchar => "VARCHAR",
        ColumnType::Bool => "BOOLEAN",
    }
}

/// Odwrotność `type_name`; `None` dla nieznanej nazwy.
pub fn type_from_name(name: &str) -> Option<ColumnType> {
    match name {
        "INT64" => Some(ColumnType::Int64),
        "VARCHAR" => Some(ColumnType::Varchar),
        "BOOLEAN" => Some(ColumnType::Bool),
        _ => None,
    }
}

// ---------------------------------------------------------------------------------------------
// Pliki z danymi
// ---------------------------------------------------------------------------------------------

/// Jeden plik .bgs należący do tabeli.
///
/// Zawsze trzymany jako `Arc<DataFile>`: jedną referencję ma metastore, po jednej każde zapytanie,
/// które zaplanowało czytanie tego pliku. Gdy tabela zostanie usunięta, metastore ustawia `deleted`
/// i oddaje swoją referencję; plik znika z dysku w `drop`, czyli gdy odda ją też ostatnie zapytanie.
#[derive(Debug)]
pub struct DataFile {
    path: PathBuf,
    // `AtomicBool`, a nie `bool`: flagę zmieniamy przez współdzieloną referencję (`&self`),
    // a obiekt mogą widzieć naraz różne wątki.
    deleted: AtomicBool,
}

impl DataFile {
    fn new(path: PathBuf) -> Arc<DataFile> {
        Arc::new(DataFile { path, deleted: AtomicBool::new(false) })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for DataFile {
    fn drop(&mut self) {
        if self.deleted.load(Ordering::SeqCst) {
            // Błędy ignorujemy: w najgorszym razie plik zostanie skasowany przy następnym starcie.
            let _ = fs::remove_file(&self.path);
            if let Some(dir) = self.path.parent() {
                let _ = fs::remove_dir(dir); // udaje się tylko, gdy katalog tabeli jest już pusty
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Tabele
// ---------------------------------------------------------------------------------------------

/// Migawka tabeli w chwili wywołania. Lista plików się nie zmienia, nawet jeśli później ktoś
/// zrobi COPY albo usunie tabelę – pliki z migawki istnieją, dopóki migawka żyje.
#[derive(Debug, Clone)]
pub struct TableSnapshot {
    pub id: String,
    pub name: String,
    pub schema: Schema,
    pub files: Vec<Arc<DataFile>>,
}

/// Tabela w pamięci metastore.
struct Table {
    id: String,
    name: String,
    schema: Schema,
    files: Vec<Arc<DataFile>>,
}

impl Table {
    fn snapshot(&self) -> TableSnapshot {
        TableSnapshot {
            id: self.id.clone(),
            name: self.name.clone(),
            schema: self.schema.clone(),
            files: self.files.clone(), // klonuje tylko wskaźniki Arc (zwiększa liczniki), nie pliki
        }
    }
}

/// Postać metastore w pliku metastore.json.
#[derive(Serialize, Deserialize)]
struct StoredMetastore {
    tables: Vec<StoredTable>,
}

#[derive(Serialize, Deserialize)]
struct StoredTable {
    id: String,
    name: String,
    columns: Vec<StoredColumn>,
    files: Vec<String>, // nazwy plików w katalogu tables/<id>/
}

#[derive(Serialize, Deserialize)]
struct StoredColumn {
    name: String,
    #[serde(rename = "type")] // `type` to słowo kluczowe Rusta, w JSON chcemy jednak "type"
    ty: String,
}

// ---------------------------------------------------------------------------------------------
// Metastore
// ---------------------------------------------------------------------------------------------

/// Metastore współdzielony przez wszystkie wątki serwera (jako `Arc<Metastore>`).
pub struct Metastore {
    data_dir: PathBuf,
    // `Mutex` – naraz tylko jeden wątek czyta/zmienia listę tabel. Blokadę trzymamy krótko:
    // nigdy podczas czytania CSV ani plików .bgs.
    tables: Mutex<Vec<Table>>,
}

impl Metastore {
    /// Otwiera metastore w katalogu danych (tworzy pusty, jeśli go nie ma) i sprząta osierocone pliki.
    pub fn open(data_dir: &Path) -> Result<Metastore> {
        fs::create_dir_all(data_dir.join(TABLES_DIR))?;

        let mut tables = Vec::new();
        let path = data_dir.join(METASTORE_FILE);
        if path.exists() {
            let text = fs::read_to_string(&path)?;
            let stored: StoredMetastore = serde_json::from_str(&text)
                .map_err(|e| DbError::Internal(format!("niepoprawny {}: {}", METASTORE_FILE, e)))?;
            for st in stored.tables {
                let table = table_from_stored(data_dir, st, &tables)?;
                tables.push(table);
            }
        }

        // Resztka po zapisie przerwanym przed `rename` – nieistotna, bo metastore.json jest kompletny.
        let tmp = data_dir.join(METASTORE_TMP);
        if tmp.exists() {
            fs::remove_file(&tmp)?;
        }
        remove_orphans(data_dir, &tables)?;

        Ok(Metastore { data_dir: data_dir.to_path_buf(), tables: Mutex::new(tables) })
    }

    /// Tworzy tabelę i zwraca jej ID. Zbiera wszystkie problemy naraz (MultipleProblemsError).
    pub fn create_table(&self, name: &str, columns: Vec<ColumnDef>) -> Result<String> {
        let mut tables = self.tables.lock().unwrap();

        let problems = new_table_problems(&tables, name, &columns);
        if !problems.is_empty() {
            return Err(DbError::BadRequest(problems));
        }

        let id = uuid::Uuid::new_v4().to_string();
        let dir = table_dir(&self.data_dir, &id);
        fs::create_dir(&dir)?;
        tables.push(Table { id: id.clone(), name: name.to_string(), schema: Schema { columns }, files: Vec::new() });

        if let Err(e) = self.save(&tables) {
            // Zapis się nie udał – cofamy zmianę, żeby pamięć zgadzała się z dyskiem.
            tables.pop();
            let _ = fs::remove_dir(&dir);
            return Err(e);
        }
        Ok(id)
    }

    /// Sprawdza definicję nowej tabeli bez jej tworzenia (API łączy te problemy z błędami typów kolumn).
    pub fn validate_new_table(&self, name: &str, columns: &[ColumnDef]) -> Vec<Problem> {
        let tables = self.tables.lock().unwrap();
        new_table_problems(&tables, name, columns)
    }

    /// Usuwa tabelę z metastore. Pliki znikną z dysku, gdy przestaną ich używać trwające zapytania.
    pub fn drop_table(&self, id: &str) -> Result<()> {
        let mut tables = self.tables.lock().unwrap();
        let index = find_index(&tables, id)?;
        let table = tables.remove(index);

        if let Err(e) = self.save(&tables) {
            tables.insert(index, table);
            return Err(e);
        }

        for f in &table.files {
            f.deleted.store(true, Ordering::SeqCst);
        }
        if table.files.is_empty() {
            let _ = fs::remove_dir(table_dir(&self.data_dir, &table.id));
        }
        // Tu `table` wychodzi z zasięgu: metastore oddaje swoje referencje do plików.
        Ok(())
    }

    /// Lista wszystkich tabel (w kolejności utworzenia).
    pub fn list_tables(&self) -> Vec<TableSnapshot> {
        let tables = self.tables.lock().unwrap();
        let mut result = Vec::new();
        for t in tables.iter() {
            result.push(t.snapshot());
        }
        result
    }

    /// Tabela o danym ID.
    pub fn get_table(&self, id: &str) -> Option<TableSnapshot> {
        let tables = self.tables.lock().unwrap();
        for t in tables.iter() {
            if t.id == id {
                return Some(t.snapshot());
            }
        }
        None
    }

    /// Tabela o danej nazwie (dla planisty – zapytania odwołują się do tabel po nazwie).
    pub fn find_table(&self, name: &str) -> Option<TableSnapshot> {
        let tables = self.tables.lock().unwrap();
        for t in tables.iter() {
            if t.name == name {
                return Some(t.snapshot());
            }
        }
        None
    }

    /// Ścieżka nowego (jeszcze nieistniejącego) pliku z danymi dla tabeli – tu COPY zapisuje dane.
    /// Plik nie jest częścią tabeli, dopóki nie zostanie przekazany do `add_file`.
    pub fn new_data_file(&self, table_id: &str) -> Result<PathBuf> {
        let tables = self.tables.lock().unwrap();
        find_index(&tables, table_id)?;
        let name = format!("{}.bgs", uuid::Uuid::new_v4());
        Ok(table_dir(&self.data_dir, table_id).join(name))
    }

    /// Dołącza gotowy plik (z `new_data_file`) do tabeli – od tej chwili widzą go nowe zapytania.
    /// Przy błędzie plik nie jest dołączony i to wywołujący powinien go skasować.
    pub fn add_file(&self, table_id: &str, path: &Path) -> Result<()> {
        let mut tables = self.tables.lock().unwrap();
        let index = find_index(&tables, table_id)?;
        if path.parent() != Some(table_dir(&self.data_dir, table_id).as_path()) {
            return Err(DbError::Internal(format!("plik {} spoza katalogu tabeli", path.display())));
        }

        tables[index].files.push(DataFile::new(path.to_path_buf()));
        if let Err(e) = self.save(&tables) {
            tables[index].files.pop();
            return Err(e);
        }
        Ok(())
    }

    /// Zapisuje metastore na dysk atomowo: plik tymczasowy → fsync → rename → fsync katalogu.
    /// `rename` w obrębie jednego systemu plików jest atomowy, więc po awarii na dysku jest
    /// albo stary, albo nowy metastore.json – nigdy połowa.
    fn save(&self, tables: &[Table]) -> Result<()> {
        let mut stored = StoredMetastore { tables: Vec::new() };
        for t in tables {
            stored.tables.push(table_to_stored(t));
        }
        let text = serde_json::to_string_pretty(&stored)
            .map_err(|e| DbError::Internal(format!("serializacja metastore: {}", e)))?;

        let tmp = self.data_dir.join(METASTORE_TMP);
        let mut file = File::create(&tmp)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?; // dane pliku tymczasowego na dysku
        fs::rename(&tmp, self.data_dir.join(METASTORE_FILE))?;
        File::open(&self.data_dir)?.sync_all()?; // sam rename (wpis w katalogu) na dysku
        Ok(())
    }
}

// ---------------------------------------------------------------------------------------------
// Funkcje pomocnicze
// ---------------------------------------------------------------------------------------------

/// Problemy z definicją nowej tabeli: nazwy tabeli i kolumn (puste, zajęte, powtórzone).
fn new_table_problems(tables: &[Table], name: &str, columns: &[ColumnDef]) -> Vec<Problem> {
    let mut problems = Vec::new();
    if name.is_empty() {
        problems.push(Problem::new("Table name must not be empty", None));
    }
    for t in tables.iter() {
        if t.name == name {
            problems.push(Problem::new("Table with this name already exists", Some(name)));
        }
    }
    if columns.is_empty() {
        problems.push(Problem::new("Table must have at least one column", None));
    }
    for i in 0..columns.len() {
        if columns[i].name.is_empty() {
            problems.push(Problem::new("Column name must not be empty", Some(&format!("column #{}", i))));
        }
        // Duplikat zgłaszamy raz – przy pierwszym powtórzeniu danej nazwy.
        let mut seen_before = 0;
        for j in 0..i {
            if columns[j].name == columns[i].name {
                seen_before += 1;
            }
        }
        if seen_before == 1 && !columns[i].name.is_empty() {
            problems.push(Problem::new("Duplicate column name", Some(&columns[i].name)));
        }
    }
    problems
}

fn table_dir(data_dir: &Path, table_id: &str) -> PathBuf {
    data_dir.join(TABLES_DIR).join(table_id)
}

fn find_index(tables: &[Table], id: &str) -> Result<usize> {
    // `enumerate()` daje pary (numer, element)
    for (i, t) in tables.iter().enumerate() {
        if t.id == id {
            return Ok(i);
        }
    }
    Err(DbError::NotFound(format!("table '{}' does not exist", id)))
}

/// Nazwa, której można bezpiecznie użyć jako jednego składnika ścieżki (bez `/`, `.`, `..`).
fn is_plain_name(s: &str) -> bool {
    !s.is_empty() && s != "." && s != ".." && !s.contains('/')
}

fn table_to_stored(t: &Table) -> StoredTable {
    let mut columns = Vec::new();
    for c in &t.schema.columns {
        columns.push(StoredColumn { name: c.name.clone(), ty: type_name(c.ty).to_string() });
    }
    let mut files = Vec::new();
    for f in &t.files {
        // Ścieżki powstają w `new_data_file`, więc zawsze mają nazwę pliku.
        if let Some(name) = f.path.file_name() {
            files.push(name.to_string_lossy().to_string());
        }
    }
    StoredTable { id: t.id.clone(), name: t.name.clone(), columns, files }
}

/// Odtwarza tabelę z metastore.json i sprawdza jej spójność (uszkodzony plik ⇒ błąd, nie panika).
fn table_from_stored(data_dir: &Path, st: StoredTable, existing: &[Table]) -> Result<Table> {
    let corrupted = |msg: String| DbError::Internal(format!("{}: tabela '{}': {}", METASTORE_FILE, st.name, msg));

    if !is_plain_name(&st.id) {
        return Err(corrupted(format!("niepoprawne id '{}'", st.id)));
    }
    for t in existing {
        if t.id == st.id || t.name == st.name {
            return Err(corrupted("powtórzone id albo nazwa tabeli".to_string()));
        }
    }

    let mut columns = Vec::new();
    for c in &st.columns {
        match type_from_name(&c.ty) {
            Some(ty) => columns.push(ColumnDef { name: c.name.clone(), ty }),
            None => return Err(corrupted(format!("nieznany typ kolumny '{}'", c.ty))),
        }
    }
    let schema = Schema::new(columns).map_err(|e| corrupted(e.to_string()))?;

    let dir = table_dir(data_dir, &st.id);
    let mut files = Vec::new();
    for name in &st.files {
        let path = dir.join(name);
        if !is_plain_name(name) || !path.is_file() {
            return Err(corrupted(format!("brak pliku z danymi '{}'", name)));
        }
        files.push(DataFile::new(path));
    }
    fs::create_dir_all(&dir)?; // tabela bez plików mogła stracić pusty katalog

    Ok(Table { id: st.id.clone(), name: st.name.clone(), schema, files })
}

/// Kasuje z katalogu tables/ wszystko, czego nie ma w metastore.
fn remove_orphans(data_dir: &Path, tables: &[Table]) -> Result<()> {
    for entry in fs::read_dir(data_dir.join(TABLES_DIR))? {
        let entry = entry?;
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().to_string();

        let mut table = None;
        for t in tables {
            if t.id == name {
                table = Some(t);
            }
        }

        match table {
            None => {
                eprintln!("metastore: usuwam osierocony {}", path.display());
                remove_path(&path)?;
            }
            Some(t) => {
                for file in fs::read_dir(&path)? {
                    let file_path = file?.path();
                    let mut known = false;
                    for f in &t.files {
                        if f.path == file_path {
                            known = true;
                        }
                    }
                    if !known {
                        eprintln!("metastore: usuwam osierocony {}", file_path.display());
                        remove_path(&file_path)?;
                    }
                }
            }
        }
    }
    Ok(())
}

fn remove_path(path: &Path) -> Result<()> {
    if path.is_dir() {
        fs::remove_dir_all(path)?;
    } else {
        fs::remove_file(path)?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Testy
// ---------------------------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    /// Pusty katalog tymczasowy, unikalny dla testu i procesu.
    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("bigosdb_metastore_{}_{}", name, std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    fn col(name: &str, ty: ColumnType) -> ColumnDef {
        ColumnDef { name: name.to_string(), ty }
    }

    /// Tworzy nowy plik z danymi (zawartość nieistotna – metastore nie czyta plików) i dołącza go.
    fn add_dummy_file(ms: &Metastore, table_id: &str) -> PathBuf {
        let path = ms.new_data_file(table_id).unwrap();
        fs::write(&path, b"dane").unwrap();
        ms.add_file(table_id, &path).unwrap();
        path
    }

    #[test]
    fn tables_survive_reopen() {
        let dir = temp_dir("reopen");
        let ms = Metastore::open(&dir).unwrap();
        let id1 = ms.create_table("osoby", vec![col("id", ColumnType::Int64), col("imie", ColumnType::Varchar)]).unwrap();
        let id2 = ms.create_table("flagi", vec![col("f", ColumnType::Bool)]).unwrap();
        let file = add_dummy_file(&ms, &id1);
        drop(ms);

        // "Restart": nowy obiekt czyta wszystko z metastore.json.
        let ms = Metastore::open(&dir).unwrap();
        let tables = ms.list_tables();
        assert_eq!(tables.len(), 2);
        assert_eq!((tables[0].id.as_str(), tables[0].name.as_str()), (id1.as_str(), "osoby"));
        assert_eq!((tables[1].id.as_str(), tables[1].name.as_str()), (id2.as_str(), "flagi"));
        assert_eq!(tables[0].schema.columns, vec![col("id", ColumnType::Int64), col("imie", ColumnType::Varchar)]);
        assert_eq!(tables[0].files.len(), 1);
        assert_eq!(tables[0].files[0].path(), file.as_path());
        assert_eq!(ms.find_table("flagi").unwrap().id, id2);
        assert!(ms.get_table("nie-ma").is_none());

        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn snapshots_keep_files_of_dropped_table() {
        let dir = temp_dir("drop");
        let ms = Metastore::open(&dir).unwrap();
        let id = ms.create_table("t", vec![col("a", ColumnType::Int64)]).unwrap();

        // Migawka sprzed COPY nie widzi pliku dołączonego później (atomowy COPY).
        let before_copy = ms.get_table(&id).unwrap();
        let file = add_dummy_file(&ms, &id);
        assert_eq!(before_copy.files.len(), 0);
        let during_select = ms.get_table(&id).unwrap();
        assert_eq!(during_select.files.len(), 1);

        // Usunięcie w trakcie "zapytania": tabeli już nie ma, ale plik jeszcze jest.
        ms.drop_table(&id).unwrap();
        assert!(ms.get_table(&id).is_none());
        assert!(file.exists());
        assert!(matches!(ms.drop_table(&id), Err(DbError::NotFound(_))));
        assert!(matches!(ms.new_data_file(&id), Err(DbError::NotFound(_))));

        // Zapytanie się kończy – plik i katalog tabeli znikają.
        drop(during_select);
        assert!(!file.exists());
        assert!(!table_dir(&dir, &id).exists());

        drop(ms);
        let ms = Metastore::open(&dir).unwrap();
        assert_eq!(ms.list_tables().len(), 0);

        fs::remove_dir_all(&dir).unwrap();
    }
}
