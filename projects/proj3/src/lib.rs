//! Baza danych BIGOS-DB (projekt 3)
//!
//! Przepływ zapytania (res/pipeline.svg):
//!   api → planner (pyta metastore) → Plan → executor (operacje na plikach przez storage) → wynik

pub mod api; // serwer HTTP i endpointy z interface/dbmsInterface.yaml
pub mod error; // DbError – błędy zamieniane na odpowiedzi HTTP
pub mod executor; // wykonanie planu: COPY i SELECT
pub mod metastore; // tabele → kolumny → pliki .bgs, zapisany na dysk
pub mod model; // struktury JSON żądań i odpowiedzi
pub mod planner; // zapytanie użytkownika → Plan
pub mod queries; // rejestr zapytań od uruchomienia serwera
pub mod storage; // warstwa składowania: format pliku .bgs (kopia biblioteki z proj2)
