//! DbError i Problem – błędy bazy zamieniane na odpowiedzi HTTP.
//!
//! Komunikaty dla użytkownika (`Problem`, `NotFound`) są po angielsku, jak interfejs REST.

use std::fmt;

use serde::Serialize;

use crate::storage::error::FormatError;

/// Jeden problem z żądaniem – element `MultipleProblemsError.problems` z interfejsu.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Problem {
    pub error: String,
    /// Opcjonalny kontekst (np. nazwa kolumny); pomijany w JSON, gdy `None`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context: Option<String>,
}

impl Problem {
    pub fn new(error: &str, context: Option<&str>) -> Problem {
        Problem {
            error: error.to_string(),
            context: context.map(|c| c.to_string()),
        }
    }
}

/// Błąd bazy danych.
#[derive(Debug)]
pub enum DbError {
    /// Nie ma takiego obiektu (tabeli, zapytania) – HTTP 404.
    NotFound(String),
    /// Żądanie jest niepoprawne; zbieramy wszystkie problemy naraz – HTTP 400.
    BadRequest(Vec<Problem>),
    /// Obiekt istnieje, ale żądana rzecz nie jest dostępna (np. błąd zapytania, które nie
    /// skończyło się porażką) – HTTP 400 z `Error {message}`.
    NotAvailable(String),
    /// Błąd warstwy składowania (plik .bgs).
    Storage(FormatError),
    /// Błąd systemu plików.
    Io(std::io::Error),
    /// Wewnętrzna niespójność (np. uszkodzony metastore.json).
    Internal(String),
}

/// Skrót: `Result<T>` zamiast `std::result::Result<T, DbError>`.
pub type Result<T> = std::result::Result<T, DbError>;

impl fmt::Display for DbError {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            DbError::NotFound(msg) => write!(f, "not found: {}", msg),
            DbError::BadRequest(problems) => {
                write!(f, "bad request:")?;
                for p in problems {
                    write!(f, " {};", p.error)?;
                }
                Ok(())
            }
            DbError::NotAvailable(msg) => write!(f, "not available: {}", msg),
            DbError::Storage(e) => write!(f, "{}", e),
            DbError::Io(e) => write!(f, "błąd wejścia/wyjścia: {}", e),
            DbError::Internal(msg) => write!(f, "błąd wewnętrzny: {}", msg),
        }
    }
}

impl std::error::Error for DbError {}

// Dzięki tym dwóm `impl From` operator `?` sam zamienia błędy IO i formatu na DbError.
impl From<std::io::Error> for DbError {
    fn from(e: std::io::Error) -> DbError {
        DbError::Io(e)
    }
}

impl From<FormatError> for DbError {
    fn from(e: FormatError) -> DbError {
        DbError::Storage(e)
    }
}
