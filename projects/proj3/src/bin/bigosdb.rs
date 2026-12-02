// Serwer bazy danych BIGOS-DB.
//
// Wywołanie: bigosdb [port=8080] [katalog_danych=./dbdata]
//   port           – port HTTP (nasłuch na 0.0.0.0, żeby działało w Dockerze)
//   katalog_danych – tu leży metastore.json i pliki .bgs tabel (musi przetrwać restart)

use std::env;
use std::path::PathBuf;
use std::process;
use std::sync::Arc;
use std::time::Instant;

use bigosdb::api::{self, AppState};
use bigosdb::metastore::Metastore;
use bigosdb::queries::QueryRegistry;

const DEFAULT_PORT: u16 = 8080;
const DEFAULT_DATA_DIR: &str = "./dbdata";

fn main() {
    let args: Vec<String> = env::args().collect();
    if args.len() > 3 {
        eprintln!("Usage: bigosdb [port={}] [katalog_danych={}]", DEFAULT_PORT, DEFAULT_DATA_DIR);
        process::exit(1);
    }

    let mut port = DEFAULT_PORT;
    if args.len() >= 2 {
        match args[1].parse::<u16>() {
            Ok(p) => port = p,
            Err(_) => {
                eprintln!("bigosdb: niepoprawny port: {}", args[1]);
                process::exit(1);
            }
        }
    }

    let mut data_dir = PathBuf::from(DEFAULT_DATA_DIR);
    if args.len() >= 3 {
        data_dir = PathBuf::from(&args[2]);
    }

    let metastore = match Metastore::open(&data_dir) {
        Ok(m) => m,
        Err(e) => {
            eprintln!("bigosdb: nie można otworzyć metastore w {}: {}", data_dir.display(), e);
            process::exit(1);
        }
    };

    eprintln!("bigosdb: katalog danych {}, tabel: {}", data_dir.display(), metastore.list_tables().len());

    let state = Arc::new(AppState { metastore, queries: QueryRegistry::default(), started: Instant::now() });
    if let Err(e) = api::run(port, state) {
        eprintln!("bigosdb: nie można uruchomić serwera na porcie {}: {}", port, e);
        process::exit(1);
    }
}
