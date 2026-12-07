//! Rejestr zapytań zgłoszonych od uruchomienia serwera: status, definicja i błędy.
//!
//! Rejestr żyje tylko w pamięci – po restarcie lista zapytań jest pusta (interfejs mówi
//! o zapytaniach „od uruchomienia”).

use std::sync::Mutex;

use crate::error::{DbError, Problem, Result};
use crate::model::{Query, QueryDefinition, QueryStatus, ShallowQuery};
use crate::storage::types::Batch;

/// Jedno zapytanie w rejestrze.
struct QueryEntry {
    id: String,
    status: QueryStatus,
    definition: QueryDefinition,
    /// Problemy, przez które zapytanie skończyło się porażką (`FAILED`).
    problems: Vec<Problem>,
    /// Wynik zakończonego `SELECT`; `None` dla `COPY`, przed zakończeniem i po zwolnieniu.
    result: Option<Vec<Batch>>,
}

/// Rejestr zapytań współdzielony przez wątki. `Default` tworzy pusty rejestr.
#[derive(Default)]
pub struct QueryRegistry {
    queries: Mutex<Vec<QueryEntry>>, // w kolejności zgłoszenia
}

impl QueryRegistry {
    /// Dodaje zapytanie w stanie `CREATED` i zwraca jego ID.
    pub fn register(&self, definition: QueryDefinition) -> String {
        let id = uuid::Uuid::new_v4().to_string();
        let mut queries = self.queries.lock().unwrap();
        queries.push(QueryEntry {
            id: id.clone(),
            status: QueryStatus::Created,
            definition,
            problems: Vec::new(),
            result: None,
        });
        id
    }

    /// Zmienia status zapytania (nieznane ID jest ignorowane).
    pub fn set_status(&self, id: &str, status: QueryStatus) {
        let mut queries = self.queries.lock().unwrap();
        for q in queries.iter_mut() {
            if q.id == id {
                q.status = status;
            }
        }
    }

    /// Kończy zapytanie sukcesem, z wynikiem (`SELECT`) albo bez (`COPY`).
    pub fn complete(&self, id: &str, result: Option<Vec<Batch>>) {
        let mut queries = self.queries.lock().unwrap();
        for q in queries.iter_mut() {
            if q.id == id {
                q.status = QueryStatus::Completed;
                q.result = result;
                return;
            }
        }
    }

    /// Kończy zapytanie porażką z podanymi problemami.
    pub fn fail(&self, id: &str, problems: Vec<Problem>) {
        let mut queries = self.queries.lock().unwrap();
        for q in queries.iter_mut() {
            if q.id == id {
                q.status = QueryStatus::Failed;
                q.problems = problems;
                return;
            }
        }
    }

    /// Wszystkie zapytania: ID i status.
    pub fn list(&self) -> Vec<ShallowQuery> {
        let queries = self.queries.lock().unwrap();
        let mut result = Vec::new();
        for q in queries.iter() {
            result.push(ShallowQuery { query_id: q.id.clone(), status: q.status });
        }
        result
    }

    /// Szczegóły zapytania.
    pub fn get(&self, id: &str) -> Option<Query> {
        let queries = self.queries.lock().unwrap();
        for q in queries.iter() {
            if q.id == id {
                return Some(Query {
                    query_id: q.id.clone(),
                    status: q.status,
                    is_result_available: q.result.is_some(),
                    query_definition: q.definition.clone(),
                });
            }
        }
        None
    }

    /// Problemy zapytania zakończonego porażką.
    pub fn problems(&self, id: &str) -> Result<Vec<Problem>> {
        let queries = self.queries.lock().unwrap();
        for q in queries.iter() {
            if q.id == id {
                if q.status != QueryStatus::Failed {
                    return Err(DbError::NotAvailable(format!("query '{}' has not failed", id)));
                }
                return Ok(q.problems.clone());
            }
        }
        Err(DbError::NotFound(format!("query '{}' does not exist", id)))
    }

    /// Wynik zakończonego `SELECT`. `flush` zwalnia go z pamięci – kolejne wywołania dostaną błąd.
    pub fn result(&self, id: &str, flush: bool) -> Result<Vec<Batch>> {
        let mut queries = self.queries.lock().unwrap();
        for q in queries.iter_mut() {
            if q.id != id {
                continue;
            }
            if let QueryDefinition::Copy(_) = q.definition {
                return Err(not_available(id, "COPY queries have no result"));
            }
            if q.status == QueryStatus::Failed {
                return Err(not_available(id, "query has failed"));
            }
            if q.status != QueryStatus::Completed {
                return Err(not_available(id, "query has not completed yet"));
            }
            // `take` zabiera wynik i zostawia `None`; `clone` kopiuje go i zostawia w rejestrze.
            let result = if flush { q.result.take() } else { q.result.clone() };
            return match result {
                Some(batches) => Ok(batches),
                None => Err(not_available(id, "result has been flushed")),
            };
        }
        Err(DbError::NotFound(format!("query '{}' does not exist", id)))
    }
}

fn not_available(id: &str, reason: &str) -> DbError {
    DbError::NotAvailable(format!("result of query '{}' is not available: {}", id, reason))
}
