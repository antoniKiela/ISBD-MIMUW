//! Serwer HTTP: routing, (de)serializacja JSON, kody odpowiedzi.
//!
//! Każde żądanie obsługuje osobny wątek. Stan serwera (`AppState`) jest współdzielony przez `Arc`.

use std::sync::Arc;
use std::thread;
use std::time::Instant;

use serde::Serialize;
use tiny_http::{Header, Method, Request, Response, Server};

use crate::error::{DbError, Problem, Result};
use crate::metastore::{Metastore, type_name};
use crate::model::{
    AUTHOR, ColumnJson, CopyQuery, ErrorJson, ExecuteQueryRequest, GetQueryResultRequest, INTERFACE_VERSION,
    MultipleProblemsError, QueryDefinition, QueryStatus, ResultBatch, SelectQuery, ShallowTable, SystemInformation,
    TableSchema,
};
use crate::{executor, planner};
use crate::queries::QueryRegistry;
use crate::storage::types::{Batch, Column, ColumnDef, ColumnType};

/// Stan serwera widoczny dla wszystkich wątków.
pub struct AppState {
    pub metastore: Metastore,
    pub queries: QueryRegistry,
    pub started: Instant,
}

/// Odpowiedź do wysłania: kod HTTP i (opcjonalnie) ciało w JSON.
struct Reply {
    status: u16,
    body: Option<String>,
}

/// Uruchamia serwer na `0.0.0.0:<port>` i obsługuje żądania w nieskończoność.
pub fn run(port: u16, state: Arc<AppState>) -> std::result::Result<(), String> {
    let server = Server::http(("0.0.0.0", port)).map_err(|e| e.to_string())?;
    eprintln!("bigosdb: nasłuch na porcie {}", port);

    for request in server.incoming_requests() {
        // `Arc::clone` – kolejny właściciel tego samego stanu; `move` przenosi go do wątku.
        let state = Arc::clone(&state);
        thread::spawn(move || handle(&state, request));
    }
    Ok(())
}

/// Obsługuje jedno żądanie: czyta ciało, wybiera endpoint, wysyła odpowiedź.
fn handle(state: &Arc<AppState>, mut request: Request) {
    let method = request.method().clone();
    let url = request.url().to_string();
    // Ścieżka bez parametrów `?...`, podzielona na segmenty: "/table/abc" → ["table", "abc"].
    let path = url.split('?').next().unwrap_or("");
    let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();

    let mut body = String::new();
    let reply = if request.as_reader().read_to_string(&mut body).is_err() {
        error_reply(400, "Request body is not valid UTF-8")
    } else {
        route(state, &method, &segments, &body)
    };

    eprintln!("{} {} -> {}", method, path, reply.status);
    send(request, reply);
}

/// Wybór endpointu po metodzie i segmentach ścieżki.
fn route(state: &Arc<AppState>, method: &Method, segments: &[&str], body: &str) -> Reply {
    let result = match (method, segments) {
        (Method::Get, ["tables"]) => get_tables(state),
        (Method::Get, ["table", id]) => get_table(state, id),
        (Method::Delete, ["table", id]) => delete_table(state, id),
        (Method::Put, ["table"]) => create_table(state, body),
        (Method::Get, ["system", "info"]) => system_info(state),
        (Method::Post, ["query"]) => submit_query(state, body),
        (Method::Get, ["queries"]) => Ok(json_reply(200, &state.queries.list())),
        (Method::Get, ["query", id]) => get_query(state, id),
        (Method::Get, ["error", id]) => get_query_error(state, id),
        (Method::Get, ["result", id]) => get_query_result(state, id, body),
        _ => return error_reply(404, &format!("Unknown endpoint: {} /{}", method, segments.join("/"))),
    };
    match result {
        Ok(reply) => reply,
        Err(e) => db_error_reply(e),
    }
}

// ---------------------------------------------------------------------------------------------
// Endpointy
// ---------------------------------------------------------------------------------------------

/// `GET /tables` – lista tabel (ID i nazwa).
fn get_tables(state: &AppState) -> Result<Reply> {
    let mut tables = Vec::new();
    for t in state.metastore.list_tables() {
        tables.push(ShallowTable { table_id: t.id, name: t.name });
    }
    Ok(json_reply(200, &tables))
}

/// `GET /table/{tableId}` – nazwa i kolumny tabeli.
fn get_table(state: &AppState, id: &str) -> Result<Reply> {
    let table = match state.metastore.get_table(id) {
        Some(t) => t,
        None => return Err(DbError::NotFound(format!("table '{}' does not exist", id))),
    };
    let mut columns = Vec::new();
    for c in &table.schema.columns {
        columns.push(ColumnJson { name: c.name.clone(), ty: type_name(c.ty).to_string() });
    }
    Ok(json_reply(200, &TableSchema { name: table.name, columns }))
}

/// `DELETE /table/{tableId}` – usunięcie tabeli (200 bez ciała).
fn delete_table(state: &AppState, id: &str) -> Result<Reply> {
    state.metastore.drop_table(id)?;
    Ok(Reply { status: 200, body: None })
}

/// `PUT /table` – utworzenie tabeli; odpowiedź to ID tabeli jako napis JSON.
fn create_table(state: &AppState, body: &str) -> Result<Reply> {
    let schema: TableSchema = match serde_json::from_str(body) {
        Ok(s) => s,
        Err(e) => return Err(invalid_body(e)),
    };

    // Interfejs dopuszcza w tabelach tylko INT64 i VARCHAR.
    let mut problems = Vec::new();
    let mut columns = Vec::new();
    for c in schema.columns {
        let ty = match c.ty.as_str() {
            "INT64" => ColumnType::Int64,
            "VARCHAR" => ColumnType::Varchar,
            _ => {
                let context = format!("column '{}': type '{}'", c.name, c.ty);
                problems.push(Problem::new("Unknown column type (allowed: INT64, VARCHAR)", Some(&context)));
                ColumnType::Int64 // zastępczo – żeby sprawdzić też nazwy pozostałych kolumn
            }
        };
        columns.push(ColumnDef { name: c.name, ty });
    }

    if !problems.is_empty() {
        // Zgłaszamy wszystko naraz: złe typy i problemy z nazwami.
        problems.extend(state.metastore.validate_new_table(&schema.name, &columns));
        return Err(DbError::BadRequest(problems));
    }

    let id = state.metastore.create_table(&schema.name, columns)?;
    Ok(json_reply(200, &id))
}

/// `GET /system/info` – wersja, autor, czas działania w sekundach.
fn system_info(state: &AppState) -> Result<Reply> {
    let info = SystemInformation {
        interface_version: INTERFACE_VERSION.to_string(),
        version: env!("CARGO_PKG_VERSION").to_string(), // wersja z Cargo.toml, wstawiana przy kompilacji
        author: AUTHOR.to_string(),
        uptime: state.started.elapsed().as_secs(),
    };
    Ok(json_reply(200, &info))
}

/// `POST /query` – planuje zapytanie, rejestruje je, uruchamia wykonanie w tle i od razu zwraca ID.
fn submit_query(state: &Arc<AppState>, body: &str) -> Result<Reply> {
    let request: ExecuteQueryRequest = match serde_json::from_str(body) {
        Ok(r) => r,
        Err(e) => return Err(invalid_body(e)),
    };
    let definition = parse_query_definition(request.query_definition)?;
    // Planowanie przed rejestracją: zapytanie z błędami (np. nieistniejąca tabela) dostaje od razu 400
    // i nie trafia do rejestru.
    let plan = planner::plan(&state.metastore, &definition)?;
    let id = state.queries.register(definition);

    let state = Arc::clone(state);
    let query_id = id.clone();
    thread::spawn(move || {
        state.queries.set_status(&query_id, QueryStatus::Running);
        match executor::execute(&state.metastore, &plan) {
            Ok(result) => state.queries.complete(&query_id, result),
            Err(problems) => state.queries.fail(&query_id, problems),
        }
    });
    Ok(json_reply(200, &id))
}

/// Rozpoznaje `COPY` (ma `sourceFilepath`) albo `SELECT` (ma `columnClauses`).
fn parse_query_definition(value: serde_json::Value) -> Result<QueryDefinition> {
    let is_copy = value.get("sourceFilepath").is_some();
    let is_select = value.get("columnClauses").is_some();
    if is_copy && !is_select {
        let copy: CopyQuery = match serde_json::from_value(value) {
            Ok(c) => c,
            Err(e) => return Err(invalid_body(e)),
        };
        return Ok(QueryDefinition::Copy(copy));
    }
    if is_select && !is_copy {
        let select: SelectQuery = match serde_json::from_value(value) {
            Ok(s) => s,
            Err(e) => return Err(invalid_body(e)),
        };
        return Ok(QueryDefinition::Select(select));
    }
    Err(DbError::BadRequest(vec![Problem::new(
        "Cannot recognize query type: expected COPY (sourceFilepath) or SELECT (columnClauses)",
        None,
    )]))
}

/// `GET /query/{queryId}` – status i definicja zapytania.
fn get_query(state: &AppState, id: &str) -> Result<Reply> {
    match state.queries.get(id) {
        Some(q) => Ok(json_reply(200, &q)),
        None => Err(DbError::NotFound(format!("query '{}' does not exist", id))),
    }
}

/// `GET /error/{queryId}` – problemy zapytania zakończonego porażką.
fn get_query_error(state: &AppState, id: &str) -> Result<Reply> {
    let problems = state.queries.problems(id)?;
    Ok(json_reply(200, &MultipleProblemsError { problems }))
}

/// `GET /result/{queryId}` – wynik `SELECT`; ciało (opcjonalne): `rowLimit`, `flushResult`.
fn get_query_result(state: &AppState, id: &str, body: &str) -> Result<Reply> {
    let request: GetQueryResultRequest = if body.trim().is_empty() {
        GetQueryResultRequest::default()
    } else {
        match serde_json::from_str(body) {
            Ok(r) => r,
            Err(e) => return Err(invalid_body(e)),
        }
    };
    let mut remaining = match request.row_limit {
        None => usize::MAX,
        Some(n) if n >= 0 => n as usize,
        Some(_) => return Err(DbError::BadRequest(vec![Problem::new("rowLimit must not be negative", None)])),
    };

    let batches = state.queries.result(id, request.flush_result)?;
    let mut result = Vec::new();
    for batch in &batches {
        if remaining == 0 {
            break;
        }
        let rows = batch.num_rows.min(remaining);
        result.push(batch_to_json(batch, rows));
        remaining -= rows;
    }
    Ok(json_reply(200, &result))
}

/// Pierwsze `rows` wierszy batcha jako element `QueryResult`.
fn batch_to_json(batch: &Batch, rows: usize) -> ResultBatch {
    let mut columns = Vec::new();
    for column in &batch.columns {
        let mut values = Vec::with_capacity(rows);
        for i in 0..rows {
            let value = match column {
                Column::Int64(v) => serde_json::Value::from(v[i]),
                Column::Bool(v) => serde_json::Value::from(v[i]),
                // Dane z pliku mogą nie być poprawnym UTF-8 – złe bajty zamieniamy na „�”.
                Column::Varchar { .. } => match column.varchar_get(i) {
                    Some(bytes) => serde_json::Value::from(String::from_utf8_lossy(bytes)),
                    None => serde_json::Value::Null,
                },
            };
            values.push(value);
        }
        columns.push(serde_json::Value::Array(values));
    }
    ResultBatch { row_count: rows, columns }
}

/// Błąd parsowania ciała żądania jako jeden problem (400).
fn invalid_body(e: serde_json::Error) -> DbError {
    DbError::BadRequest(vec![Problem::new("Invalid request body", Some(&e.to_string()))])
}

// ---------------------------------------------------------------------------------------------
// Odpowiedzi
// ---------------------------------------------------------------------------------------------

/// Odpowiedź z dowolną wartością zamienioną na JSON. `T: Serialize` znaczy: „dowolny typ,
/// który serde umie zapisać” – dzięki temu jedna funkcja obsługuje listy, struktury i napisy.
fn json_reply<T: Serialize>(status: u16, value: &T) -> Reply {
    match serde_json::to_string(value) {
        Ok(text) => Reply { status, body: Some(text) },
        Err(e) => error_reply(500, &format!("JSON serialization failed: {}", e)),
    }
}

/// `Error {message}` z danym kodem.
fn error_reply(status: u16, message: &str) -> Reply {
    json_reply(status, &ErrorJson { message: message.to_string() })
}

/// Zamiana błędu bazy na odpowiedź HTTP.
fn db_error_reply(e: DbError) -> Reply {
    match e {
        DbError::NotFound(msg) => error_reply(404, &msg),
        DbError::BadRequest(problems) => json_reply(400, &MultipleProblemsError { problems }),
        DbError::NotAvailable(msg) => error_reply(400, &msg),
        other => error_reply(500, &other.to_string()),
    }
}

fn send(request: Request, reply: Reply) {
    let mut response = Response::from_string(reply.body.unwrap_or_default()).with_status_code(reply.status);
    // Nagłówek jest stałą poprawną parą bajtów, więc `from_bytes` nie może się nie udać.
    if let Ok(header) = Header::from_bytes(&b"Content-Type"[..], &b"application/json"[..]) {
        response = response.with_header(header);
    }
    if let Err(e) = request.respond(response) {
        eprintln!("bigosdb: nie udało się wysłać odpowiedzi: {}", e);
    }
}
