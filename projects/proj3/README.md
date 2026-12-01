# Projekt 3 – baza danych BIGOS-DB

Serwer bazy danych z interfejsem REST (`interface/dbmsInterface.yaml`): tabele opisane w trwałym **metastore**,
wczytywanie danych z CSV (`COPY`) i odczyt całych tabel (`SELECT`). Dane tabel są przechowywane w plikach `.bgs`
(format z projektu 2).

> Dokument w budowie – pełna instrukcja uruchomienia (lokalnie i w Dockerze) pojawi się wraz z serwerem.

## Budowanie

Wymagany Rust (`cargo`) i kompilator C (biblioteka `zstd` buduje libzstd ze źródeł).

```
make all      # serwer w target/release/bigosdb
make test     # testy metastore (trwałość po restarcie, usuwanie tabeli w trakcie zapytania)
```

## Struktura kodu

- `src/storage/` – **kopia biblioteki formatu `.bgs` z `projects/proj2`** (commit `0902de3`); zmiany: ścieżki
  modułów (`crate::x` → `crate::storage::x`) i usunięte testy (przetestowane w proj2). Kopia, a nie zależność,
  żeby projekt budował się samodzielnie (także jako obraz Dockera) i żeby nie zmieniać oddanego projektu 2.
- `src/metastore.rs`, `src/planner.rs`, `src/executor.rs`, `src/api.rs` – metastore, planista, wykonawca i interfejs
  użytkownika zgodnie z rysunkiem `res/pipeline.svg`.
