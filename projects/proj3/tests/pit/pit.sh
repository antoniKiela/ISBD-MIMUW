#!/usr/bin/env bash
# Testy PIT: zbudowany serwer sprawdzany przez REST (curl), także po restarcie.
# Użycie: make pit   (albo bash tests/pit/pit.sh z katalogu projects/proj3)
set -u
cd "$(dirname "$0")/../.."

BIN=target/release/bigosdb
PORT=18123
URL=http://localhost:$PORT
TMP=$(mktemp -d)
CSV=$PWD/tests/data/osoby.csv
FAILED=0
trap 'kill $PID 2>/dev/null; rm -rf "$TMP"' EXIT

start() {
    $BIN $PORT "$TMP/db" 2>>"$TMP/log" &
    PID=$!
    for _ in $(seq 50); do
        curl -s $URL/system/info >/dev/null && return
        sleep 0.1
    done
    echo "Serwer nie wystartował:"; cat "$TMP/log"; exit 1
}
stop() { kill $PID; wait $PID 2>/dev/null; }

# check <opis> <oczekiwane> <faktyczne>
check() {
    if [ "$2" == "$3" ]; then echo "OK   $1"; else echo "FAIL $1: oczekiwano '$2', jest '$3'"; FAILED=1; fi
}
code() { curl -s -o /dev/null -w '%{http_code}' "$@"; }
query() { curl -s -X POST $URL/query -d "{\"queryDefinition\":$1}" | tr -d '"'; }
# Czeka na koniec zapytania i wypisuje jego status.
status() {
    for _ in $(seq 50); do
        s=$(curl -s $URL/query/$1 | grep -o '"status":"[A-Z]*"' | cut -d'"' -f4)
        if [ "$s" == COMPLETED ] || [ "$s" == FAILED ]; then echo $s; return; fi
        sleep 0.1
    done
    echo TIMEOUT
}

SCHEMA='{"name":"osoby","columns":[{"name":"id","type":"INT64"},{"name":"imie","type":"VARCHAR"}]}'
SELECT='{"columnClauses":[{"tableName":"osoby","columnName":"imie"},{"tableName":"osoby","columnName":"id"}]}'
RESULT='[{"rowCount":3,"columns":[["Ala","Kowalski, Jan","Zażółć"],[1,2,3]]}]'

start
TABLE=$(curl -s -X PUT $URL/table -d "$SCHEMA" | tr -d '"')
check "GET /tables" "[{\"tableId\":\"$TABLE\",\"name\":\"osoby\"}]" "$(curl -s $URL/tables)"
check "PUT /table z istniejącą nazwą ⇒ 400" 400 "$(code -X PUT $URL/table -d "$SCHEMA")"

ID=$(query "{\"sourceFilepath\":\"$CSV\",\"destinationTableName\":\"osoby\",\"destinationColumns\":[\"id\",\"imie\"],\"doesCsvContainHeader\":true}")
check "COPY" COMPLETED "$(status $ID)"
ID=$(query "$SELECT")
check "SELECT" COMPLETED "$(status $ID)"
check "SELECT: wynik zgodny z CSV" "$RESULT" "$(curl -s $URL/result/$ID)"

ID=$(query '{"sourceFilepath":"/nie/ma/pliku.csv","destinationTableName":"osoby"}')
check "COPY z nieistniejącego pliku" FAILED "$(status $ID)"
check "GET /error dla FAILED" 200 "$(code $URL/error/$ID)"
check "SELECT z nieistniejącej tabeli ⇒ 400" 400 "$(code -X POST $URL/query -d '{"queryDefinition":{"columnClauses":[{"tableName":"x","columnName":"y"}]}}')"

stop; start
check "po restarcie: tabela jest" "[{\"tableId\":\"$TABLE\",\"name\":\"osoby\"}]" "$(curl -s $URL/tables)"
check "po restarcie: rejestr zapytań pusty" "[]" "$(curl -s $URL/queries)"
ID=$(query "$SELECT"); status $ID >/dev/null
check "po restarcie: dane są" "$RESULT" "$(curl -s $URL/result/$ID)"

check "DELETE /table" 200 "$(code -X DELETE $URL/table/$TABLE)"
check "GET /table po usunięciu ⇒ 404" 404 "$(code $URL/table/$TABLE)"
check "pliki tabeli usunięte z dysku" "" "$(ls "$TMP/db/tables")"

[ $FAILED == 0 ] && echo "Wszystkie testy PIT przeszły." || echo "Niektóre testy PIT nie przeszły."
exit $FAILED
