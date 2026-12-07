# Projekt 3 – baza danych BIGOS-DB

## Budowanie i testy

Wymagany Rust (`cargo`) i kompilator C (biblioteka `zstd` buduje libzstd ze źródeł); do `make docker` – Docker.

```
make all      # serwer: target/release/bigosdb
make test     # testy metastore
make pit      # testy przez REST (bash + curl), w tym restart serwera
make docker   # obraz Dockera "bigosdb"
```

`src/storage/` to kopia biblioteki formatu `.bgs` z `projects/proj2` (zmienione tylko ścieżki modułów), dzięki
czemu projekt i obraz Dockera budują się samodzielnie.

## Uruchomienie lokalne

```
target/release/bigosdb [port=8080] [katalog_danych=./dbdata]
```

W katalogu danych leżą `metastore.json` i pliki tabel. Ścieżki do plików CSV w `COPY` są ścieżkami na maszynie serwera.

## Uruchomienie w Dockerze

```
make docker
docker run -d --init --name bigos -p 8080:8080 \
    -v "$PWD/tests/data":/data \
    -v bigos-data:/var/lib/bigos \
    bigosdb
```

- Katalog z plikami CSV (tu przykładowy `tests/data`) jest widoczny w kontenerze pod `/data`, np.
  `"sourceFilepath": "/data/osoby.csv"`.
- Dane bazy leżą w wolumenie `bigos-data`, więc przetrwają restart i usunięcie kontenera.
- `--init` pozwala zatrzymać serwer od razu przez `docker stop`.

## Przykład

Dla serwera w Dockerze uruchomionego jak wyżej (plik `tests/data/osoby.csv`):

```
curl -X PUT localhost:8080/table -d '{"name":"osoby","columns":[{"name":"id","type":"INT64"},{"name":"imie","type":"VARCHAR"},{"name":"wiek","type":"INT64"}]}'
curl -X POST localhost:8080/query -d '{"queryDefinition":{"sourceFilepath":"/data/osoby.csv","destinationTableName":"osoby","doesCsvContainHeader":true}}'
curl -X POST localhost:8080/query -d '{"queryDefinition":{"columnClauses":[{"tableName":"osoby","columnName":"imie"}]}}'
curl localhost:8080/query/<queryId>                         # status: CREATED → RUNNING → COMPLETED / FAILED
curl -X GET localhost:8080/result/<queryId> -d '{"rowLimit":10}'
```

## Zakres i interpretacja interfejsu

- **Zaimplementowane jest tylko to, czego wymaga `PROJECT.md`.** Interfejs (`POST /query` ma tagi `proj3` i `proj4`)
  opisuje już pełny `SelectQuery`, ale `PROJECT.md` wymaga tylko odczytu wszystkich wierszy tabeli. Dlatego
  `SELECT` przyjmuje wyłącznie referencje do kolumn (`{tableName, columnName}`) z jednej tabeli, a `whereClause`,
  `orderByClause`, `limitClause`, literały, funkcje i operatory zwracają 400. Liczbę zwracanych wierszy ogranicza
  `rowLimit` w `GET /result/{queryId}`.
- **`COPY`**: kolumna CSV nr i trafia do kolumny tabeli `destinationColumns[i]`, nadmiarowe kolumny CSV są pomijane;
  bez `destinationColumns` liczba kolumn CSV musi być równa liczbie kolumn tabeli. System nie ma wartości `NULL`,
  więc każda kolumna tabeli musi być zasilona dokładnie raz. Nagłówek CSV jest tylko pomijany.
- Błędy wykrywalne bez czytania danych (np. nieistniejąca tabela) dają 400 już w `POST /query`. Błędy danych
  (np. `abc` w kolumnie INT64, brak pliku) kończą zapytanie statusem `FAILED`, szczegóły są w `GET /error/{queryId}`.
- `QueryResult` zawiera jeden element na grupę wierszy (do 1024 wierszy); `flushResult: true` zwalnia wynik.
  Lista zapytań obejmuje tylko zapytania od uruchomienia serwera, a tabele są trwałe.
