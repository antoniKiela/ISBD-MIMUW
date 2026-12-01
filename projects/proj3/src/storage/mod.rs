//! Warstwa składowania – kopia biblioteki formatu BIGOS (`.bgs`) z `projects/proj2` (commit `0902de3`).
//! Zmiany względem oryginału: ścieżki `crate::x` zamienione na `crate::storage::x`; usunięte testy
//! (moduły `#[cfg(test)]`) – kod był przetestowany w proj2.

pub mod encoding; // zigzag, VLE, delta, kodowanie chunków INT64, BOOLEAN i VARCHAR
pub mod error; // FormatError – wspólny typ błędu warstwy składowania
pub mod format; // stałe formatu pliku i metadane chunków
pub mod reader; // FileReader – deserializator
pub mod types; // reprezentacja danych w pamięci: Schema, Column, Batch, BATCH_SIZE
pub mod writer; // FileWriter – serializator
