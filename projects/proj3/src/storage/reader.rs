// FileReader – deserializator: otwiera plik BIGOS, wczytuje stopkę i odczytuje grupy wierszy.
//
// Użycie:
//   let r = FileReader::open(path)?;          // czyta i sprawdza nagłówek, końcówkę i stopkę
//   for i in 0..r.num_row_groups() {
//       let batch = r.read_row_group(i, &[0, 2])?;   // tylko kolumny 0 i 2
//   }
//
// W pamięci trzymamy tylko schemat i metadane chunków; dane czytamy grupa po grupie,
// więc plik może być większy niż RAM. Chunki czytamy przez `read_exact_at` (pread),
// który nie zmienia pozycji w pliku – metody przyjmują `&self`, więc wiele wątków może
// czytać ten sam plik jednocześnie.

use std::fs::File;
use std::os::unix::fs::FileExt;
use std::path::Path;

use crate::storage::encoding::{decode_column, read_vle};
use crate::storage::error::{FormatError, Result};
use crate::storage::format::{
    column_type_from_byte, ChunkMeta, RowGroupMeta, HEADER_LEN, MAGIC, TAIL_LEN, VERSION,
};
use crate::storage::types::{Batch, ColumnDef, Schema, BATCH_SIZE};

pub struct FileReader {
    file: File,
    schema: Schema,
    row_groups: Vec<RowGroupMeta>,
}

impl FileReader {
    /// Otwiera plik i sprawdza jego strukturę (bez czytania danych kolumn).
    pub fn open(path: &Path) -> Result<FileReader> {
        let file = File::open(path)?;
        let file_len = file.metadata()?.len();
        if file_len < HEADER_LEN + TAIL_LEN {
            return Err(FormatError::Corrupted("plik za krótki".to_string()));
        }

        // Nagłówek: magia + wersja.
        let mut header = [0u8; HEADER_LEN as usize];
        file.read_exact_at(&mut header, 0)?;
        if &header[..5] != MAGIC {
            return Err(FormatError::Corrupted("brak magii BIGOS na początku pliku".to_string()));
        }
        if header[5] != VERSION {
            return Err(FormatError::Corrupted(format!("nieobsługiwana wersja {}", header[5])));
        }

        // Końcówka: długość stopki (u32 LE) + magia.
        let mut tail = [0u8; TAIL_LEN as usize];
        file.read_exact_at(&mut tail, file_len - TAIL_LEN)?;
        if &tail[4..] != MAGIC {
            return Err(FormatError::Corrupted(
                "brak magii BIGOS na końcu pliku (niedokończony zapis?)".to_string(),
            ));
        }
        let footer_len = u32::from_le_bytes([tail[0], tail[1], tail[2], tail[3]]) as u64;
        if footer_len > file_len - HEADER_LEN - TAIL_LEN {
            return Err(FormatError::Corrupted("długość stopki większa niż plik".to_string()));
        }

        // Stopka leży tuż przed końcówką; dane chunków – między nagłówkiem a stopką.
        let footer_start = file_len - TAIL_LEN - footer_len;
        let mut footer = vec![0u8; footer_len as usize];
        file.read_exact_at(&mut footer, footer_start)?;
        let (schema, row_groups) = parse_footer(&footer, footer_start)?;

        Ok(FileReader { file, schema, row_groups })
    }

    pub fn schema(&self) -> &Schema {
        &self.schema
    }

    pub fn num_row_groups(&self) -> usize {
        self.row_groups.len()
    }

    /// Liczba wierszy w grupie `i`; `None`, gdy takiej grupy nie ma.
    pub fn row_group_rows(&self, i: usize) -> Option<u64> {
        self.row_groups.get(i).map(|rg| rg.row_count)
    }

    /// Odczytuje grupę wierszy `i`, ale tylko kolumny o numerach z `columns`
    /// (w podanej kolejności). Zwrócony batch ma kolumny w tej samej kolejności co `columns`.
    pub fn read_row_group(&self, i: usize, columns: &[usize]) -> Result<Batch> {
        let rg = match self.row_groups.get(i) {
            Some(rg) => rg,
            None => {
                return Err(FormatError::InvalidData(format!("brak grupy wierszy nr {}", i)));
            }
        };

        let mut result = Vec::with_capacity(columns.len());
        for &c in columns {
            let def = match self.schema.columns.get(c) {
                Some(def) => def,
                None => return Err(FormatError::InvalidData(format!("brak kolumny nr {}", c))),
            };
            let chunk = &rg.chunks[c];
            let mut bytes = vec![0u8; chunk.size as usize];
            self.file.read_exact_at(&mut bytes, chunk.offset)?;
            result.push(decode_column(def.ty, &bytes, rg.row_count as usize, chunk.raw_size)?);
        }

        Ok(Batch { num_rows: rg.row_count as usize, columns: result })
    }

    /// Odczytuje cały plik (wszystkie grupy, wszystkie kolumny).
    pub fn read_all(&self) -> Result<Vec<Batch>> {
        let mut all_columns = Vec::new();
        for c in 0..self.schema.columns.len() {
            all_columns.push(c);
        }
        let mut batches = Vec::with_capacity(self.row_groups.len());
        for i in 0..self.row_groups.len() {
            batches.push(self.read_row_group(i, &all_columns)?);
        }
        Ok(batches)
    }
}

/// Parsuje stopkę (format opisany w `writer::encode_footer`) i sprawdza, że każdy chunk
/// leży w obszarze danych: `HEADER_LEN ≤ offset` oraz `offset + size ≤ footer_start`.
fn parse_footer(buf: &[u8], footer_start: u64) -> Result<(Schema, Vec<RowGroupMeta>)> {
    let mut pos = 0;

    // Schemat. Nie rezerwujemy pamięci z góry według liczb z pliku – każda iteracja
    // zużywa bajty stopki, więc uszkodzona liczba kończy się błędem „ucięta stopka”.
    let num_columns = read_vle(buf, &mut pos)?;
    let mut columns = Vec::new();
    for _ in 0..num_columns {
        let ty = column_type_from_byte(read_u8(buf, &mut pos)?)?;
        let name_len = read_vle(buf, &mut pos)? as usize;
        let name_bytes = read_bytes(buf, &mut pos, name_len)?;
        let name = match String::from_utf8(name_bytes.to_vec()) {
            Ok(name) => name,
            Err(_) => return Err(FormatError::Corrupted("nazwa kolumny to nie UTF-8".to_string())),
        };
        columns.push(ColumnDef { name, ty });
    }
    let schema = match Schema::new(columns) {
        Ok(schema) => schema,
        Err(e) => return Err(FormatError::Corrupted(format!("niepoprawny schemat: {}", e))),
    };

    // Grupy wierszy.
    let num_row_groups = read_vle(buf, &mut pos)?;
    let mut row_groups = Vec::new();
    for _ in 0..num_row_groups {
        let row_count = read_vle(buf, &mut pos)?;
        if row_count > BATCH_SIZE as u64 {
            return Err(FormatError::Corrupted(format!(
                "grupa wierszy ma {} wierszy, a maksimum to {}",
                row_count, BATCH_SIZE
            )));
        }
        let mut chunks = Vec::with_capacity(schema.columns.len());
        for _ in 0..schema.columns.len() {
            let offset = read_u64_le(buf, &mut pos)?;
            let size = read_u64_le(buf, &mut pos)?;
            let raw_size = read_vle(buf, &mut pos)?;
            let in_data_area = match offset.checked_add(size) {
                Some(end) => offset >= HEADER_LEN && end <= footer_start,
                None => false, // offset + size przekracza u64
            };
            if !in_data_area {
                return Err(FormatError::Corrupted(format!(
                    "chunk (offset {}, rozmiar {}) poza obszarem danych",
                    offset, size
                )));
            }
            chunks.push(ChunkMeta { offset, size, raw_size });
        }
        row_groups.push(RowGroupMeta { row_count, chunks });
    }

    if pos != buf.len() {
        return Err(FormatError::Corrupted("nadmiarowe bajty w stopce".to_string()));
    }
    Ok((schema, row_groups))
}

fn read_u8(buf: &[u8], pos: &mut usize) -> Result<u8> {
    let bytes = read_bytes(buf, pos, 1)?;
    Ok(bytes[0])
}

/// Liczba u64 zapisana na 8 bajtach little-endian (najmłodszy bajt pierwszy).
fn read_u64_le(buf: &[u8], pos: &mut usize) -> Result<u64> {
    let b = read_bytes(buf, pos, 8)?;
    Ok(u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]))
}

/// Zwraca `len` bajtów od `*pos` i przesuwa `*pos`; błąd, gdy stopka się kończy.
fn read_bytes<'a>(buf: &'a [u8], pos: &mut usize, len: usize) -> Result<&'a [u8]> {
    match buf.get(*pos..pos.saturating_add(len)) {
        Some(bytes) => {
            *pos += len;
            Ok(bytes)
        }
        None => Err(FormatError::Corrupted("ucięta stopka".to_string())),
    }
}
