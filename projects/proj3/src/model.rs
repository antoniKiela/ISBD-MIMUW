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

// ---------------------------------------------------------------------------------------------
// Zapytania
// ---------------------------------------------------------------------------------------------

/// `CopyQuery`: wczytanie pliku CSV do tabeli.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CopyQuery {
    /// Ścieżka do pliku CSV z perspektywy serwera.
    pub source_filepath: String,
    pub destination_table_name: String,
    /// Kolumna CSV nr i trafia do kolumny tabeli `destination_columns[i]`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub destination_columns: Option<Vec<String>>,
    /// `#[serde(default)]` – brak pola w JSON oznacza `false` (domyślna wartość z interfejsu).
    #[serde(default)]
    pub does_csv_contain_header: bool,
}

/// `SelectQuery`. Wyrażenia trzymamy jako surowy JSON (`serde_json::Value`): odsyłamy definicję
/// zapytania z tą samą treścią, z jaką przyszła, a poprawność wyrażeń sprawdza planista.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SelectQuery {
    pub column_clauses: Vec<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub where_clause: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order_by_clause: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit_clause: Option<serde_json::Value>,
}

/// Definicja zapytania: `COPY` albo `SELECT`.
/// `untagged` – w JSON nie ma pola z nazwą wariantu, zapisujemy samą zawartość
/// (tak jak `oneOf` w interfejsie).
#[derive(Debug, Clone, Serialize)]
#[serde(untagged)]
pub enum QueryDefinition {
    Copy(CopyQuery),
    Select(SelectQuery),
}

/// `ExecuteQueryRequest`: ciało `POST /query`. Definicję wczytujemy najpierw jako surowy JSON,
/// żeby samodzielnie rozpoznać rodzaj zapytania i zgłosić czytelny błąd.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExecuteQueryRequest {
    pub query_definition: serde_json::Value,
}

/// `QueryStatus`. `SCREAMING_SNAKE_CASE` zapisuje warianty jako "CREATED", "RUNNING" itd.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum QueryStatus {
    Created,
    Planning,
    Running,
    Completed,
    Failed,
}

/// `ShallowQuery`: element odpowiedzi `GET /queries`.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShallowQuery {
    pub query_id: String,
    pub status: QueryStatus,
}

/// `Query`: odpowiedź `GET /query/{queryId}`.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Query {
    pub query_id: String,
    pub status: QueryStatus,
    pub is_result_available: bool,
    pub query_definition: QueryDefinition,
}

/// `GetQueryResultRequest`: opcjonalne ciało `GET /result/{queryId}`.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GetQueryResultRequest {
    pub row_limit: Option<i64>,
    #[serde(default)]
    pub flush_result: bool,
}

/// Element `QueryResult`: porcja wierszy. Kolumny to tablice JSON liczb, napisów albo wartości logicznych.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResultBatch {
    pub row_count: usize,
    pub columns: Vec<serde_json::Value>,
}
