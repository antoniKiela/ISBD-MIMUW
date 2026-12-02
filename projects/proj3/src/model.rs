//! Struktury JSON żądań i odpowiedzi – odpowiedniki schematów z interface/dbmsInterface.yaml.
//!
//! `#[serde(rename_all = "camelCase")]` zamienia nazwy pól Rusta (`table_id`) na nazwy z interfejsu (`tableId`).

use serde::{Deserialize, Serialize};

use crate::error::Problem;

/// Wersja interfejsu z dbmsInterface.yaml (`info.version`).
pub const INTERFACE_VERSION: &str = "2.1.0";

/// Autor systemu – pole `author` w `/system/info`.
pub const AUTHOR: &str = "Antoni Kiela";

/// `Column`: opis jednej kolumny. Typ trzymamy jako napis, żeby nieznany typ zgłosić jako
/// czytelny problem, a nie ogólny błąd parsowania JSON.
#[derive(Debug, Serialize, Deserialize)]
pub struct ColumnJson {
    pub name: String,
    #[serde(rename = "type")]
    pub ty: String,
}

/// `TableSchema`: ciało `PUT /table` i odpowiedź `GET /table/{tableId}`.
#[derive(Debug, Serialize, Deserialize)]
pub struct TableSchema {
    pub name: String,
    pub columns: Vec<ColumnJson>,
}

/// `ShallowTable`: element odpowiedzi `GET /tables`.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShallowTable {
    pub table_id: String,
    pub name: String,
}

/// `SystemInformation`: odpowiedź `GET /system/info`.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SystemInformation {
    pub interface_version: String,
    pub version: String,
    pub author: String,
    pub uptime: u64,
}

/// `Error`: ogólny błąd (np. 404).
#[derive(Debug, Serialize)]
pub struct ErrorJson {
    pub message: String,
}

/// `MultipleProblemsError`: błąd z listą problemów (400).
#[derive(Debug, Serialize)]
pub struct MultipleProblemsError {
    pub problems: Vec<Problem>,
}
