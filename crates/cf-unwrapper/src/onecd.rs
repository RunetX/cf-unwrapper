//! Read-only storage reader for 1CD 8.2.14.0 / 8.3.8.0.
//!
//! Adapted from Infactum/onec_dtools database_reader.py, revision
//! 99c0b394f51fbd4225735ab37068c2dae00fdc00 (Copyright (c) 2015 infactum, MIT).
//! See licenses/onec_dtools-MIT.txt. Bounds, cycle checks and brace parsing are new.
//! Storage primitives. Configuration views and guarded writes are separate modules.

pub mod configuration;
mod journal;

use crate::brace::{Doc, Node};
use std::collections::{HashMap, HashSet};
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::Arc;

type Result<T> = std::result::Result<T, String>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Version {
    V8214,
    V838,
}

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::V8214 => "8.2.14.0",
            Self::V838 => "8.3.8.0",
        })
    }
}

#[derive(Clone, Debug)]
pub struct Header {
    pub version: Version,
    pub page_size: u32,
    pub pages: u32,
}

fn part(b: &[u8], at: usize, len: usize) -> Result<&[u8]> {
    let end = at.checked_add(len).ok_or("1CD: offset overflow")?;
    b.get(at..end).ok_or_else(|| "1CD: truncated data".into())
}
fn u16le(b: &[u8], at: usize) -> Result<u16> {
    Ok(u16::from_le_bytes(part(b, at, 2)?.try_into().unwrap()))
}
fn u32le(b: &[u8], at: usize) -> Result<u32> {
    Ok(u32::from_le_bytes(part(b, at, 4)?.try_into().unwrap()))
}
fn u64le(b: &[u8], at: usize) -> Result<u64> {
    Ok(u64::from_le_bytes(part(b, at, 8)?.try_into().unwrap()))
}
fn utf16(b: &[u8]) -> Result<String> {
    if b.len() % 2 != 0 {
        return Err("1CD: odd UTF-16 length".into());
    }
    String::from_utf16(
        &b.chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect::<Vec<_>>(),
    )
    .map_err(|e| format!("1CD: invalid UTF-16: {e}"))
}

impl Header {
    pub fn parse(bytes: &[u8], file_length: u64) -> Result<Self> {
        if part(bytes, 0, 8)? != b"1CDBMSV8" {
            return Err("1CD: invalid signature (encrypted or unsupported file)".into());
        }
        let version = match part(bytes, 8, 4)? {
            [8, 2, 14, 0] => Version::V8214,
            [8, 3, 8, 0] => Version::V838,
            v => {
                return Err(format!(
                    "1CD: unsupported version {}.{}.{}.{}",
                    v[0], v[1], v[2], v[3]
                ))
            }
        };
        let pages = u32le(bytes, 12)?;
        let page_size = if version == Version::V838 {
            u32le(bytes, 20)?
        } else {
            4096
        };
        if !matches!(page_size, 4096 | 8192 | 16384 | 32768 | 65536) {
            return Err(format!("1CD: unsupported page size {page_size}"));
        }
        if pages < 3 || file_length != u64::from(pages) * u64::from(page_size) {
            return Err("1CD: file length does not match declared pages".into());
        }
        Ok(Self {
            version,
            page_size,
            pages,
        })
    }
}

#[derive(Clone, Debug)]
pub struct Field {
    pub name: String,
    pub kind: String,
    pub nullable: bool,
    pub length: usize,
    pub precision: usize,
    pub offset: usize,
    pub size: usize,
}

#[derive(Clone, Debug)]
pub struct Table {
    pub name: String,
    pub fields: Vec<Field>,
    pub data_page: u32,
    pub blob_page: u32,
    pub index_page: u32,
    pub row_size: usize,
}

fn text(n: &Node) -> Result<&str> {
    n.str()
        .or_else(|| n.atom())
        .ok_or_else(|| "1CD: expected table descriptor scalar".into())
}
fn number(n: &Node) -> Result<usize> {
    text(n)?
        .parse()
        .map_err(|_| "1CD: invalid descriptor integer".into())
}
fn named<'a>(nodes: &'a [Node], name: &str) -> Result<&'a [Node]> {
    nodes
        .iter()
        .find_map(|n| {
            let v = n.list();
            (v.first().and_then(Node::str) == Some(name)).then_some(v)
        })
        .ok_or_else(|| format!("1CD: missing {name} descriptor"))
}

impl Table {
    pub fn parse(description: &str) -> Result<Self> {
        let doc = Doc::parse(description.trim_start_matches('\u{feff}').trim())?;
        if doc.roots.len() != 1 {
            return Err("1CD: multiple table descriptor roots".into());
        }
        let nodes = doc.roots[0].list();
        let name = text(nodes.first().ok_or("1CD: empty table description")?)?.to_owned();
        let raw_fields = &named(nodes, "Fields")?[1..];
        let mut fields = Vec::new();
        let mut names = HashSet::new();
        let mut offset: usize = if raw_fields
            .iter()
            .any(|n| n.get(1).and_then(Node::str) == Some("RV"))
        {
            17
        } else {
            1
        };
        for raw in raw_fields {
            let row = raw.list();
            if row.len() != 6 {
                return Err(format!("1CD: invalid field descriptor in {name}"));
            }
            let field_name = text(&row[0])?.to_owned();
            if !names.insert(field_name.clone()) {
                return Err(format!("1CD: duplicate field {field_name}"));
            }
            let kind = text(&row[1])?.to_owned();
            let nullable = match number(&row[2])? {
                0 => false,
                1 => true,
                _ => return Err("1CD: invalid nullable flag".into()),
            };
            let length = number(&row[3])?;
            let precision = number(&row[4])?;
            let payload = match kind.as_str() {
                "B" => Some(length),
                "L" => Some(1),
                "N" => (length / 2).checked_add(1),
                "NC" => length.checked_mul(2),
                "NVC" => length.checked_mul(2).and_then(|v| v.checked_add(2)),
                "RV" => Some(16),
                "NT" | "I" => Some(8),
                "DT" => Some(7),
                _ => return Err(format!("1CD: unsupported field type {kind} in {name}")),
            }
            .ok_or("1CD: field size overflow")?;
            let size = payload
                .checked_add(usize::from(nullable))
                .ok_or("1CD: field size overflow")?;
            let field_offset = if kind == "RV" {
                if nullable {
                    return Err("1CD: nullable RV unsupported".into());
                }
                1
            } else {
                offset
            };
            if kind != "RV" {
                offset = offset.checked_add(size).ok_or("1CD: row size overflow")?;
            }
            fields.push(Field {
                name: field_name,
                kind,
                nullable,
                length,
                precision,
                offset: field_offset,
                size,
            });
        }
        let files = named(nodes, "Files")?;
        if files.len() != 4 {
            return Err("1CD: invalid Files descriptor".into());
        }
        let page = |i| {
            u32::try_from(number(&files[i])?).map_err(|_| "1CD: page number overflow".to_owned())
        };
        Ok(Self {
            name,
            fields,
            data_page: page(1)?,
            blob_page: page(2)?,
            index_page: page(3)?,
            row_size: offset.max(5),
        })
    }
}

#[derive(Debug)]
struct Object {
    length: u64,
    pages: Vec<u32>,
}

/// Holds a read-only handle. On Windows, sharing permits readers, but denies writers.
/// Other platforms require an offline copy until the platform's lock protocol is implemented.
pub struct Database {
    file: File,
    header: Header,
    objects: HashMap<u32, Arc<Object>>,
    pub locale: String,
    pub tables: Vec<Table>,
}

impl Database {
    pub fn open(path: &Path) -> Result<Self> {
        let mut options = OpenOptions::new();
        options.read(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            options.share_mode(1); // FILE_SHARE_READ: refuse concurrent write handles.
        }
        let file = options
            .open(path)
            .map_err(|e| format!("1CD: cannot open read-only: {e}"))?;
        Self::from_handle(file)
    }

    fn from_handle(mut file: File) -> Result<Self> {
        file.rewind().map_err(|e| e.to_string())?;
        let length = file.metadata().map_err(|e| e.to_string())?.len();
        let mut bytes = [0; 24];
        file.read_exact(&mut bytes)
            .map_err(|e| format!("1CD: header: {e}"))?;
        let header = Header::parse(&bytes, length)?;
        let mut db = Self {
            file,
            header,
            objects: HashMap::new(),
            locale: String::new(),
            tables: Vec::new(),
        };
        let root = db.object(2)?;
        let bytes = if db.header.version == Version::V838 {
            db.blob(&root, 1, None)?
        } else {
            db.object_bytes(&root, 0, root.length)?
        };
        db.locale = std::str::from_utf8(part(&bytes, 0, 32)?)
            .map_err(|e| e.to_string())?
            .trim_end_matches('\0')
            .to_owned();
        let count = u32le(&bytes, 32)? as usize;
        if count > bytes.len().saturating_sub(36) / 4 {
            return Err("1CD: root table count exceeds data".into());
        }
        let mut table_names = HashSet::new();
        for i in 0..count {
            let pointer = u32le(&bytes, 36 + i * 4)?;
            let desc = if db.header.version == Version::V838 {
                String::from_utf8(db.blob(&root, pointer, None)?).map_err(|e| e.to_string())?
            } else {
                let object = db.object(pointer)?;
                utf16(&db.object_bytes(&object, 0, object.length)?)?
            };
            let table = Table::parse(&desc)?;
            if !table_names.insert(table.name.clone()) {
                return Err("1CD: duplicate table".into());
            }
            db.tables.push(table);
        }
        Ok(db)
    }

    pub fn header(&self) -> &Header {
        &self.header
    }

    fn page(&mut self, page: u32) -> Result<Vec<u8>> {
        if page == 0 || page >= self.header.pages {
            return Err(format!("1CD: page out of range: {page}"));
        }
        self.file
            .seek(SeekFrom::Start(
                u64::from(page) * u64::from(self.header.page_size),
            ))
            .map_err(|e| e.to_string())?;
        let mut bytes = vec![0; self.header.page_size as usize];
        self.file
            .read_exact(&mut bytes)
            .map_err(|e| format!("1CD: page {page}: {e}"))?;
        Ok(bytes)
    }

    fn object(&mut self, start: u32) -> Result<Arc<Object>> {
        if let Some(object) = self.objects.get(&start) {
            return Ok(Arc::clone(object));
        }
        let head = self.page(start)?;
        let ps = self.header.page_size as usize;
        let (length, level) = match self.header.version {
            Version::V838 => {
                if &head[..2] != b"\x1c\xfd" {
                    return Err(format!("1CD: unsupported object signature at page {start}"));
                }
                (u64le(&head, 16)?, u16le(&head, 2)?)
            }
            Version::V8214 => {
                if &head[..8] != b"1CDBOBV8" {
                    return Err(format!("1CD: invalid object signature at page {start}"));
                }
                (u64::from(u32le(&head, 8)?), 1)
            }
        };
        let count = length.div_ceil(ps as u64);
        if count >= u64::from(self.header.pages) {
            return Err("1CD: object length exceeds file".into());
        }
        if level > 1 {
            return Err(format!("1CD: allocation level {level} is unsupported"));
        }
        let count = count as usize;
        let mut pages = Vec::new();
        let mut seen = HashSet::from([start]);
        if level == 0 {
            if count > (ps - 24) / 4 {
                return Err("1CD: level-0 allocation table too small".into());
            }
            for i in 0..count {
                pages.push(u32le(&head, 24 + i * 4)?);
            }
        } else {
            let capacity = if self.header.version == Version::V838 {
                ps / 4
            } else {
                1023
            };
            let indexes = count.div_ceil(capacity);
            if indexes > (ps - 24) / 4 {
                return Err("1CD: level-1 allocation table too small".into());
            }
            for i in 0..indexes {
                let page = u32le(&head, 24 + i * 4)?;
                if !seen.insert(page) {
                    return Err("1CD: cyclic allocation table".into());
                }
                let index = self.page(page)?;
                let (offset, n) = if self.header.version == Version::V838 {
                    (0, capacity.min(count - pages.len()))
                } else {
                    let n = u32le(&index, 0)? as usize;
                    if n == 0 || n > capacity || n > count - pages.len() {
                        return Err("1CD: invalid legacy allocation count".into());
                    }
                    (4, n)
                };
                for j in 0..n {
                    pages.push(u32le(&index, offset + j * 4)?);
                }
            }
        }
        if pages.len() != count {
            return Err("1CD: incomplete allocation table".into());
        }
        for &p in &pages {
            if p == 0 || p >= self.header.pages || !seen.insert(p) {
                return Err("1CD: duplicate or invalid data page".into());
            }
        }
        let object = Arc::new(Object { length, pages });
        self.objects.insert(start, Arc::clone(&object));
        Ok(object)
    }

    fn object_bytes(&mut self, object: &Object, offset: u64, length: u64) -> Result<Vec<u8>> {
        if offset
            .checked_add(length)
            .filter(|&end| end <= object.length)
            .is_none()
        {
            return Err("1CD: object read out of bounds".into());
        }
        let len = usize::try_from(length).map_err(|_| "1CD: object too large for address space")?;
        let mut out = Vec::new();
        out.try_reserve_exact(len)
            .map_err(|_| "1CD: object allocation failed")?;
        let ps = u64::from(self.header.page_size);
        let mut pos = offset;
        while out.len() < len {
            let page = self.page(
                *object
                    .pages
                    .get((pos / ps) as usize)
                    .ok_or("1CD: missing data page")?,
            )?;
            let at = (pos % ps) as usize;
            let take = (len - out.len()).min(page.len() - at);
            out.extend_from_slice(&page[at..at + take]);
            pos += take as u64;
        }
        Ok(out)
    }

    fn blob(&mut self, object: &Object, mut block: u32, length: Option<u32>) -> Result<Vec<u8>> {
        if length == Some(0) {
            return Ok(Vec::new());
        }
        if length.is_some_and(|len| u64::from(len) > object.length) {
            return Err("1CD: blob length exceeds object".into());
        }
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        while block != 0 {
            if !seen.insert(block) {
                return Err("1CD: cyclic blob chain".into());
            }
            let bytes = self.object_bytes(object, u64::from(block) * 256, 256)?;
            let size = u16le(&bytes, 4)? as usize;
            if size == 0 || size > 250 {
                return Err("1CD: invalid blob chunk length".into());
            }
            if length.is_some_and(|len| out.len() + size > len as usize) {
                return Err("1CD: blob chain exceeds declared length".into());
            }
            out.extend_from_slice(&bytes[6..6 + size]);
            block = u32le(&bytes, 0)?;
        }
        if length.is_some_and(|len| out.len() != len as usize) {
            return Err("1CD: truncated blob chain".into());
        }
        if length.is_none() && out.is_empty() {
            return Err("1CD: empty root blob".into());
        }
        Ok(out)
    }

    /// Returns live rows only. Row zero/deleted records are marked 1 by the format.
    /// This low-level API does not interpret CONFIG / CONFIGSAVE overlay semantics.
    pub fn rows(&mut self, table: &Table) -> Result<Vec<Vec<u8>>> {
        if table.row_size < 5 {
            return Err("1CD: invalid row size".into());
        }
        if table.data_page == 0 {
            return Ok(Vec::new());
        }
        let object = self.object(table.data_page)?;
        if object.length % table.row_size as u64 != 0 {
            return Err(format!("1CD: partial row in {}", table.name));
        }
        let data = self.object_bytes(&object, 0, object.length)?;
        let mut rows = Vec::new();
        for row in data.chunks_exact(table.row_size) {
            match row[0] {
                0 => rows.push(row.to_vec()),
                1 => (),
                flag => return Err(format!("1CD: unknown row marker {flag}")),
            }
        }
        Ok(rows)
    }

    pub fn field_bytes<'a>(row: &'a [u8], field: &Field) -> Result<Option<&'a [u8]>> {
        let value = part(row, field.offset, field.size)?;
        if field.nullable {
            match value.first().copied().ok_or("1CD: missing null marker")? {
                0 => Ok(None),
                1 => Ok(Some(&value[1..])),
                _ => Err("1CD: invalid null marker".into()),
            }
        } else {
            Ok(Some(value))
        }
    }

    pub fn string(row: &[u8], field: &Field) -> Result<Option<String>> {
        let Some(b) = Self::field_bytes(row, field)? else {
            return Ok(None);
        };
        let value = match field.kind.as_str() {
            "NC" => utf16(b)?.trim_end_matches('\0').to_owned(),
            "NVC" => utf16(part(
                b,
                2,
                usize::from(u16le(b, 0)?)
                    .checked_mul(2)
                    .ok_or("1CD: string length overflow")?,
            )?)?,
            _ => return Err("1CD: field is not a string".into()),
        };
        Ok(Some(value))
    }

    pub fn blob_field(
        &mut self,
        table: &Table,
        row: &[u8],
        field: &Field,
    ) -> Result<Option<Vec<u8>>> {
        if !matches!(field.kind.as_str(), "I" | "NT") {
            return Err("1CD: field is not a blob".into());
        }
        let Some(b) = Self::field_bytes(row, field)? else {
            return Ok(None);
        };
        let length = u32le(b, 4)?;
        if length == 0 {
            return Ok(Some(Vec::new()));
        }
        let object = self.object(table.blob_page)?;
        self.blob(&object, u32le(b, 0)?, Some(length)).map(Some)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::sync::atomic::{AtomicU64, Ordering};

    static NEXT: AtomicU64 = AtomicU64::new(0);
    struct Fixture(std::path::PathBuf);
    impl Fixture {
        fn new(bytes: &[u8]) -> Self {
            let path = std::env::temp_dir().join(format!(
                "cf-unwrapper-1cd-{}-{}.bin",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            File::create_new(&path).unwrap().write_all(bytes).unwrap();
            Self(path)
        }
        fn open(&self) -> Result<Database> {
            Database::open(&self.0)
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }
    fn p32(b: &mut [u8], at: usize, value: u32) {
        b[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }
    fn chunk(b: &mut [u8], at: usize, next: u32, data: &[u8]) {
        assert!(data.len() <= 250);
        p32(b, at, next);
        b[at + 4..at + 6].copy_from_slice(&(data.len() as u16).to_le_bytes());
        b[at + 6..at + 6 + data.len()].copy_from_slice(data);
    }
    // All bytes generated here; no platform files or third-party fixtures.
    fn fixture(legacy: bool, level: u16) -> Vec<u8> {
        let ps = 4096;
        let mut b = vec![0; ps * 16];
        b[..8].copy_from_slice(b"1CDBMSV8");
        b[8..12].copy_from_slice(if legacy {
            &[8, 2, 14, 0]
        } else {
            &[8, 3, 8, 0]
        });
        p32(&mut b, 12, 16);
        p32(&mut b, 20, ps as u32);
        let mut object = |start: usize, data: usize, index: usize, len: usize| {
            if legacy {
                b[start * ps..start * ps + 8].copy_from_slice(b"1CDBOBV8");
                p32(&mut b, start * ps + 8, len as u32);
                p32(&mut b, start * ps + 24, index as u32);
                p32(&mut b, index * ps, 1);
                p32(&mut b, index * ps + 4, data as u32);
            } else {
                b[start * ps..start * ps + 2].copy_from_slice(b"\x1c\xfd");
                b[start * ps + 2..start * ps + 4].copy_from_slice(&level.to_le_bytes());
                b[start * ps + 16..start * ps + 24].copy_from_slice(&(len as u64).to_le_bytes());
                p32(
                    &mut b,
                    start * ps + 24,
                    if level == 0 { data } else { index } as u32,
                );
                if level == 1 {
                    p32(&mut b, index * ps, data as u32);
                }
            }
        };
        object(2, 3, 10, 1024);
        object(4, 5, 11, 42);
        object(6, 7, 12, 768);
        let desc = "{\"TEST\",{\"Fields\",{\"NAME\",\"NVC\",0,4,0,\"CS\"},{\"DATA\",\"I\",0,0,0,\"CS\"}},{\"Indexes\"},{\"Recordlock\",\"0\"},{\"Files\",4,6,0}}";
        let mut root = vec![0; 40];
        root[..5].copy_from_slice(b"ru_RU");
        p32(&mut root, 32, 1);
        p32(&mut root, 36, if legacy { 8 } else { 2 });
        if legacy {
            b[3 * ps..3 * ps + 40].copy_from_slice(&root);
            let desc: Vec<_> = desc.encode_utf16().flat_map(u16::to_le_bytes).collect();
            b[8 * ps..8 * ps + 8].copy_from_slice(b"1CDBOBV8");
            p32(&mut b, 8 * ps + 8, desc.len() as u32);
            p32(&mut b, 8 * ps + 24, 13);
            p32(&mut b, 13 * ps, 1);
            p32(&mut b, 13 * ps + 4, 9);
            b[9 * ps..9 * ps + desc.len()].copy_from_slice(&desc);
        } else {
            chunk(&mut b, 3 * ps + 256, 0, &root);
            chunk(&mut b, 3 * ps + 512, 0, desc.as_bytes());
        }
        // Live row (19 bytes), deleted row, second live row. Blob crosses two chunks.
        // NVC(4) = 10 bytes + I = 8 bytes + deletion marker = 19.
        if legacy {
            p32(&mut b, 4 * ps + 8, 57);
        } else {
            b[4 * ps + 16..4 * ps + 24].copy_from_slice(&57u64.to_le_bytes());
        }
        b[5 * ps + 1..5 * ps + 3].copy_from_slice(&1u16.to_le_bytes());
        b[5 * ps + 3..5 * ps + 5].copy_from_slice(&('Я' as u16).to_le_bytes());
        p32(&mut b, 5 * ps + 11, 1);
        p32(&mut b, 5 * ps + 15, 6);
        b[5 * ps + 19] = 1;
        chunk(&mut b, 7 * ps + 256, 2, b"abc");
        chunk(&mut b, 7 * ps + 512, 0, b"def");
        b
    }

    #[test]
    fn reads_both_versions_and_allocation_levels() {
        for (legacy, level) in [(false, 0), (false, 1), (true, 1)] {
            let file = Fixture::new(&fixture(legacy, level));
            let mut db = file.open().unwrap();
            assert_eq!(db.locale, "ru_RU");
            assert_eq!(db.tables.len(), 1);
            let table = db.tables[0].clone();
            assert_eq!(table.row_size, 19);
            let rows = db.rows(&table).unwrap();
            assert_eq!(rows.len(), 2);
            assert_eq!(
                Database::string(&rows[0], &table.fields[0])
                    .unwrap()
                    .as_deref(),
                Some("Я")
            );
            assert_eq!(
                db.blob_field(&table, &rows[0], &table.fields[1])
                    .unwrap()
                    .unwrap(),
                b"abcdef"
            );
            assert_eq!(
                db.blob_field(&table, &rows[1], &table.fields[1])
                    .unwrap()
                    .unwrap(),
                b""
            );
            drop(db);
            assert_eq!(
                std::fs::read(&file.0).unwrap(),
                fixture(legacy, level),
                "reader must not change bytes"
            );
        }
    }

    #[test]
    fn rejects_invalid_header_and_truncation() {
        let b = fixture(false, 0);
        for len in 0..24 {
            assert!(Header::parse(&b[..len], b.len() as u64).is_err());
        }
        let mut bad = b.clone();
        bad[8] = 9;
        assert!(Header::parse(&bad, bad.len() as u64)
            .unwrap_err()
            .contains("9.3.8.0"));
        assert!(Header::parse(&b, b.len() as u64 - 1).is_err());
        let mut bad = b.clone();
        p32(&mut bad, 20, 0);
        assert!(Header::parse(&bad, bad.len() as u64).is_err());
    }

    #[test]
    fn rejects_allocation_cycles_ranges_and_unknown_levels() {
        for (level, at, value) in [
            (0, 2 * 4096 + 24, 2),
            (0, 2 * 4096 + 24, 16),
            (1, 10 * 4096, 10),
        ] {
            let mut b = fixture(false, level);
            p32(&mut b, at, value);
            assert!(Fixture::new(&b).open().is_err());
        }
        let err = Fixture::new(&fixture(false, 2)).open().err().unwrap();
        assert!(err.contains("level 2"));
    }

    #[test]
    fn reads_across_page_boundaries_and_rejects_duplicate_pages() {
        for level in [0, 1] {
            let mut b = fixture(false, level);
            b[6 * 4096 + 16..6 * 4096 + 24].copy_from_slice(&8192u64.to_le_bytes());
            let pointers = if level == 0 { 6 * 4096 + 24 } else { 12 * 4096 };
            p32(&mut b, pointers + 4, 8);
            b[8 * 4096 - 2..8 * 4096 + 2].copy_from_slice(b"abcd");
            let file = Fixture::new(&b);
            let mut db = file.open().unwrap();
            let obj = db.object(6).unwrap();
            assert_eq!(db.object_bytes(&obj, 4094, 4).unwrap(), b"abcd");
            assert!(db.object_bytes(&obj, 8191, 2).is_err());
            p32(&mut b, pointers + 4, 7);
            let file = Fixture::new(&b);
            let mut db = file.open().unwrap();
            assert!(db.object(6).is_err());
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_reader_refuses_writers() {
        let file = Fixture::new(&fixture(false, 0));
        let db = file.open().unwrap();
        assert!(OpenOptions::new().write(true).open(&file.0).is_err());
        assert!(file.open().is_ok(), "other readers may share the file");
        drop(db);
        let writer = OpenOptions::new().write(true).open(&file.0).unwrap();
        assert!(file.open().is_err());
        drop(writer);
    }

    #[test]
    fn rejects_blob_cycles_bad_lengths_and_partial_rows() {
        for (at, value) in [(7 * 4096 + 512, 1), (5 * 4096 + 15, 5), (5 * 4096 + 15, 7)] {
            let mut b = fixture(false, 0);
            p32(&mut b, at, value);
            let f = Fixture::new(&b);
            let mut db = f.open().unwrap();
            let t = db.tables[0].clone();
            let rows = db.rows(&t).unwrap();
            assert!(db.blob_field(&t, &rows[0], &t.fields[1]).is_err());
        }
        let mut b = fixture(false, 0);
        b[4 * 4096 + 16..4 * 4096 + 24].copy_from_slice(&58u64.to_le_bytes());
        let f = Fixture::new(&b);
        let mut db = f.open().unwrap();
        let t = db.tables[0].clone();
        assert!(db.rows(&t).is_err());
        let mut b = fixture(false, 0);
        p32(&mut b, 3 * 4096 + 256, 1);
        assert!(Fixture::new(&b).open().is_err());
    }

    #[test]
    fn parses_row_version_and_rejects_bad_descriptors() {
        let desc="{\"T\",{\"Fields\",{\"N\",\"N\",1,5,0,\"CS\"},{\"V\",\"RV\",0,0,0,\"CS\"}},{\"Files\",1,2,3}}";
        let t = Table::parse(desc).unwrap();
        assert_eq!(
            (
                t.fields[0].offset,
                t.fields[0].size,
                t.fields[1].offset,
                t.row_size
            ),
            (17, 4, 1, 21)
        );
        assert!(Table::parse(&desc.replace("\"RV\"", "\"UNKNOWN\"")).is_err());
        assert!(Table::parse(&desc.replace("1,5,0", "2,5,0")).is_err());
        let mut row = vec![0; t.row_size];
        assert_eq!(Database::field_bytes(&row, &t.fields[0]).unwrap(), None);
        row[17] = 2;
        assert!(Database::field_bytes(&row, &t.fields[0]).is_err());
        assert!(Database::field_bytes(&row[..2], &t.fields[0]).is_err());
    }
}
