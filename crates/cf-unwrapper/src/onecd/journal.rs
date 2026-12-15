//! Offline CONFIGSAVE writer. Restricted to a validated 8.3.8 layout.
//! Neither CONFIG nor application tables are write targets. No file/page allocation.
use super::{configuration::*, u16le, u32le, Database, Result as R, Version};
use crate::container::{self, Entry};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File, OpenOptions},
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};
const ROW: usize = 301;
const LIMIT: usize = 256 * 1024 * 1024;
fn side(path: &Path) -> PathBuf {
    path.with_extension("1CD.kent-journal")
}
pub(super) fn pending(path: &Path) -> bool {
    side(path).try_exists().unwrap_or(true)
}
fn io(e: std::io::Error) -> String {
    e.to_string()
}
fn exclusive(path: &Path) -> R<File> {
    if !cfg!(windows)
        || fs::canonicalize(path)
            .map_err(io)?
            .to_string_lossy()
            .starts_with(r"\\?\UNC\")
        || !path
            .file_name()
            .is_some_and(|f| f.eq_ignore_ascii_case("1Cv8.1CD"))
        || !fs::symlink_metadata(path).map_err(io)?.is_file()
    {
        return Err("local Windows 1Cv8.1CD required".into());
    }
    let mut o = OpenOptions::new();
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        o.share_mode(0);
    }
    o.read(true)
        .write(true)
        .open(path)
        .map_err(|e| format!("exclusive open: {e}"))
}
fn write32(b: &mut [u8], p: usize, v: usize) {
    b[p..p + 4].copy_from_slice(&(v as u32).to_le_bytes())
}
fn write16(b: &mut [u8], p: usize, v: usize) {
    b[p..p + 2].copy_from_slice(&(v as u16).to_le_bytes())
}
// The collation key has a shared prefix, a variable middle and zero padding.
// Only accept the ASCII alphabet for which platform keys were verified.
fn key(name: &str) -> R<Vec<u8>> {
    if name.len() > 128 || name.is_empty() {
        return Err("unsupported record name".into());
    }
    let mut k = Vec::new();
    for b in name.bytes() {
        match b {
            b'0'..=b'9' => k.push(0x12 + (b - b'0') * 2),
            b'a'..=b'z' => k.push(0x27 + (b - b'a') * 2),
            b'-' => k.extend([6, 16]),
            b'.' => k.push(9),
            _ => return Err(format!("unsupported index character in {name}")),
        }
    }
    k.extend([1, name.len() as u8 + 4, 0, 16]);
    Ok(k)
}
fn leaf(ps: usize, keys: &[(Vec<u8>, usize)]) -> R<Vec<u8>> {
    let mut b = vec![0; ps];
    write16(&mut b, 0, 3);
    write16(&mut b, 2, keys.len());
    b[4..12].fill(255);
    b[14..22].fill(255);
    b[22..30].copy_from_slice(&[32, 0, 16, 0, 16, 0, 8, 0]);
    let mut start = 30;
    let mut end = ps;
    let mut prev = &[][..];
    for (k, i) in keys {
        let n = prev.iter().zip(k).take_while(|(a, b)| a == b).count();
        if start + 8 + k.len() - n > end {
            return Err("CONFIGSAVE index would require splitting".into());
        }
        end -= k.len() - n;
        b[end..end + k.len() - n].copy_from_slice(&k[n..]);
        write32(&mut b, start, *i);
        write16(&mut b, start + 4, n);
        write16(&mut b, start + 6, 392 - k.len());
        prev = k;
        start += 8;
    }
    write16(&mut b, 12, end - start);
    Ok(b)
}
fn timestamp(mut t: u64) -> [u8; 7] {
    t /= 10000;
    let mut days = (t / 86400).min(3652058);
    let mut y = 1;
    let leap = |y: u64| y % 4 == 0 && (y % 100 != 0 || y % 400 == 0);
    loop {
        let ny = 365 + u64::from(leap(y));
        if days < ny {
            break;
        }
        days -= ny;
        y += 1;
    }
    let mut m = 1;
    for n in [
        31,
        28 + u64::from(leap(y)),
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ] {
        if days < n {
            break;
        }
        m += 1;
        days -= n
    }
    [
        y / 100,
        y % 100,
        m,
        days + 1,
        t / 3600 % 24,
        t / 60 % 60,
        t % 60,
    ]
    .map(|n| ((n / 10) * 16 + n % 10) as u8)
}
fn fill(data: &mut [u8], blob: &mut [u8], index: &mut [u8], ps: usize, map: &Map) -> R<()> {
    let rows = data.len() / ROW;
    let blocks = blob.len() / 256;
    let root = u32le(index, ps)? as usize;
    if rows <= map.len()
        || data.len() % ROW != 0
        || blocks == 0
        || blob.len() % 256 != 0
        || index.len() % ps != 0
        || root < 2
        || root >= index.len() / ps
        || u32le(index, 4)? != 1
        || u16le(index, ps + 4)? != 392
        || u16le(index, ps + 6)? != 128
        || u16le(index, root * ps)? != 3
        || index[root * ps + 4..root * ps + 12] != [255; 8]
    {
        return Err("unsupported CONFIGSAVE capacity or index tree".into());
    }
    let mut keys = Vec::new();
    let mut block = 1;
    let mut slot = 1;
    for (name, e) in map {
        let row = &mut data[slot * ROW..(slot + 1) * ROW];
        let k = key(name)?;
        keys.push((k, slot));
        row.fill(0);
        write16(row, 1, name.len());
        for p in 0..128 {
            row[3 + p * 2] = name.as_bytes().get(p).copied().unwrap_or(b' ')
        }
        row[259..266].copy_from_slice(&timestamp(e.created));
        row[266..273].copy_from_slice(&timestamp(e.modified));
        row[273] = 0x10;
        row[295] = 0x10;
        let len = e.data.len();
        if len == 0 || block + len.div_ceil(250) > blocks {
            return Err("not enough reserved CONFIGSAVE blob blocks".into());
        }
        for (i, pair) in format!("1{len:020}0")
            .as_bytes()
            .chunks_exact(2)
            .enumerate()
        {
            row[276 + i] = ((pair[0] - 48) << 4) | (pair[1] - 48);
        }
        write32(row, 287, block);
        write32(row, 291, len);
        for (i, chunk) in e.data.chunks(250).enumerate() {
            let piece = &mut blob[block * 256..(block + 1) * 256];
            piece.fill(0);
            if (i + 1) * 250 < len {
                write32(piece, 0, block + 1)
            }
            write16(piece, 4, chunk.len());
            piece[6..6 + chunk.len()].copy_from_slice(chunk);
            block += 1;
        }
        slot += 1;
    }
    data[0] = 1;
    write32(data, 1, if slot < rows { slot } else { 0 });
    for i in slot..rows {
        let row = &mut data[i * ROW..(i + 1) * ROW];
        row[0] = 1;
        write32(row, 1, if i + 1 < rows { i + 1 } else { 0 });
    }
    write32(blob, 0, if block < blocks { block } else { 0 });
    for i in block..blocks {
        write32(blob, 256 * i, if i + 1 < blocks { i + 1 } else { 0 });
        write16(blob, 256 * i + 4, 0)
    }
    keys.sort();
    index[root * ps..(root + 1) * ps].copy_from_slice(&leaf(ps, &keys)?);
    Ok(())
}
type Pages = BTreeMap<u32, (Vec<u8>, Vec<u8>)>;
fn prepare(db: &mut Database, map: &Map) -> R<Pages> {
    let t = table(db, "CONFIGSAVE")?;
    let ps = db.header().page_size as usize;
    if db.header().version != Version::V838
        || db.locale != "ru_RU"
        || ps != 8192
        || t.row_size != ROW
        || !t
            .fields
            .iter()
            .map(|f| (f.name.as_str(), f.offset, f.size))
            .eq([
                ("FILENAME", 1, 258),
                ("CREATION", 259, 7),
                ("MODIFIED", 266, 7),
                ("ATTRIBUTES", 273, 3),
                ("DATASIZE", 276, 11),
                ("BINARYDATA", 287, 8),
                ("PARTNO", 295, 6),
            ])
    {
        return Err("unsupported CONFIGSAVE layout for writing".into());
    }
    let ids = [t.data_page, t.blob_page, t.index_page];
    let mut reserved = BTreeSet::new();
    let mut buffers = Vec::new();
    let mut total = 0;
    for id in ids {
        let obj = db.object(id)?;
        total += obj.length;
        if total > LIMIT as u64
            || id < 3
            || obj.pages.is_empty()
            || !reserved.insert(id)
            || obj.pages.iter().any(|&p| p < 3 || !reserved.insert(p))
            || u16le(&db.page(id)?, 2)? != 0
        {
            return Err("unsupported CONFIGSAVE allocation".into());
        }
        buffers.push(db.object_bytes(&obj, 0, obj.length)?);
    }
    if db.object(2)?.pages.iter().any(|p| reserved.contains(p)) {
        return Err("overlap with database catalog".into());
    }
    for other in db.tables.clone() {
        if other.name == "CONFIGSAVE" {
            continue;
        }
        for id in [other.data_page, other.blob_page, other.index_page] {
            if id == 0 {
                continue;
            }
            if reserved.contains(&id) || db.object(id)?.pages.iter().any(|p| reserved.contains(p)) {
                return Err("overlapping object pages".into());
            }
        }
    }
    let [data, blob, index] = buffers.as_mut_slice() else {
        unreachable!()
    };
    fill(data, blob, index, ps, map)?;
    let mut pages = Pages::new();
    for (id, buf) in ids.into_iter().zip(buffers) {
        let obj = db.object(id)?;
        let mut changed = false;
        for (&p, chunk) in obj.pages.iter().zip(buf.chunks(ps)) {
            let old = db.page(p)?;
            if !old.starts_with(chunk) {
                let mut new = old.clone();
                new[..chunk.len()].copy_from_slice(chunk);
                pages.insert(p, (old, new));
                changed = true;
            }
        }
        if changed {
            let old = db.page(id)?;
            let mut new = old.clone();
            write32(
                &mut new,
                4,
                u32le(&old, 4)?.checked_add(1).ok_or("version overflow")? as usize,
            );
            pages.insert(id, (old, new));
        }
    }
    Ok(pages)
}
fn transaction_image(path: &Path, db: &mut Database, pages: &Pages) -> R<Vec<u8>> {
    let mut bytes = b"KENT1CD1".to_vec();
    let mut header = [0; 32];
    db.file
        .rewind()
        .and_then(|_| db.file.read_exact(&mut header))
        .map_err(io)?;
    bytes.extend(header);
    bytes.extend(Sha256::digest(
        fs::canonicalize(path)
            .map_err(io)?
            .to_string_lossy()
            .as_bytes(),
    ));
    for (page, (before, after)) in pages {
        bytes.extend(page.to_le_bytes());
        bytes.extend(Sha256::digest(after));
        bytes.extend(before);
    }
    bytes.extend(Sha256::digest(&bytes));
    Ok(bytes)
}
fn commit(file: &mut File, pages: &Pages, undo: bool) -> R<()> {
    for (id, (before, after)) in pages {
        let bytes = if undo { before } else { after };
        file.seek(SeekFrom::Start(u64::from(*id) * 8192))
            .and_then(|_| file.write_all(bytes))
            .map_err(io)?;
    }
    file.sync_all().map_err(io)
}
fn recovery_pages(path: &Path, db: &mut Database, raw: &[u8]) -> R<Pages> {
    if raw.len() < 104
        || (raw.len() - 104) % 8228 != 0
        || Sha256::digest(&raw[..raw.len() - 32])[..] != raw[raw.len() - 32..]
        || raw[..72] != transaction_image(path, db, &Pages::new())?[..72]
        || db.header().page_size != 8192
    {
        return Err("journal integrity or database identity mismatch".into());
    }
    let t = table(db, "CONFIGSAVE")?;
    let mut allowed = BTreeSet::new();
    for id in [t.data_page, t.blob_page, t.index_page] {
        allowed.insert(id);
        allowed.extend(db.object(id)?.pages.iter().copied())
    }
    let mut pages = Pages::new();
    for chunk in raw[72..raw.len() - 32].chunks_exact(8228) {
        let id = u32le(chunk, 0)?;
        if !allowed.contains(&id) {
            return Err("out of scope journal page".into());
        }
        let now = db.page(id)?;
        if now != chunk[36..] && Sha256::digest(&now)[..] != chunk[4..36] {
            return Err("page changed outside transaction".into());
        }
        if pages.insert(id, (chunk[36..].to_vec(), now)).is_some() {
            return Err("duplicate journal page".into());
        }
    }
    Ok(pages)
}
pub(super) fn recover(path: &Path) -> R<Value> {
    let mut db = Database::from_handle(exclusive(path)?)?;
    let j = side(path);
    let metadata = fs::symlink_metadata(&j).map_err(io)?;
    if !metadata.is_file() || metadata.len() > 2 * LIMIT as u64 {
        return Err("invalid journal".into());
    }
    let pages = recovery_pages(path, &mut db, &fs::read(&j).map_err(io)?)?;
    commit(&mut db.file, &pages, true)?;
    let (main, base) = snapshot(&mut db)?;
    fs::remove_file(j).map_err(io)?;
    Ok(json!({"recovered":pages.len(),"revision":view_revision(&main,&base)}))
}
fn delta(input: &Path, base: &Map) -> R<Map> {
    let data = fs::read(input).map_err(io)?;
    let mut parts = container::read_all(&data).map_err(|e| e.to_string())?;
    if parts.len() != 2 {
        return Err("expected two-part CF".into());
    }
    let mut entries = Map::new();
    for e in parts.pop().unwrap().entries {
        if entries.insert(e.name.clone(), e).is_some() {
            return Err("duplicate record".into());
        }
    }
    image(&entries, false)?;
    let root = entries.get("root").ok_or("missing root")?;
    let existing = base.get("root").ok_or("applied configuration required")?;
    if container::content(root) != container::content(existing) {
        return Err("configuration identity changed".into());
    }
    let prior = deleted(&entries)?;
    let mut removed = base
        .keys()
        .filter(|id| id.as_str() != "deleted" && !entries.contains_key(*id))
        .cloned()
        .collect::<BTreeSet<_>>();
    removed.extend(prior);
    entries.remove("deleted");
    if !removed.is_empty() {
        let now = entries["root"].modified;
        let mut body = format!("\u{feff}{}", removed.len());
        for id in &removed {
            key(id)?;
            if entries.contains_key(id) {
                return Err("conflicting deletion".into());
            }
            body.push_str(&format!(",\"{id}\",1"))
        }
        entries.insert(
            "deleted".into(),
            Entry {
                name: "deleted".into(),
                created: now,
                modified: now,
                data: container::deflate(body.as_bytes()),
            },
        );
    }
    for n in ["versions", "version", "root"] {
        if !entries.contains_key(n) {
            return Err(format!("missing {n}"));
        }
    }
    entries.retain(|id, e| {
        matches!(id.as_str(), "root" | "version" | "versions" | "deleted")
            || base.get(id).is_none_or(|old| old.data != e.data)
    });
    Ok(entries)
}
pub(super) fn import(path: &Path, input: &Path, expected: &str) -> R<Value> {
    let mut db = Database::from_handle(exclusive(path)?)?;
    if pending(path) {
        return Err("recovery required".into());
    }
    let (main, base) = snapshot(&mut db)?;
    if view_revision(&main, &base) != expected {
        return Err("stale configuration revision".into());
    }
    let changes = delta(input, &base)?;
    let target = overlay(&base, changes.clone())?;
    let wanted = view_revision(&target, &base);
    image(&target, false)?;
    let pages = prepare(&mut db, &changes)?;
    if pages.is_empty() {
        return Ok(json!({"revision":wanted,"pages":0}));
    }
    let j = side(path);
    let bytes = transaction_image(path, &mut db, &pages)?;
    let mut log = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&j)
        .map_err(io)?;
    log.write_all(&bytes)
        .and_then(|_| log.sync_all())
        .map_err(io)?;
    drop(log);
    let result = commit(&mut db.file, &pages, false).and_then(|_| {
        let (new, applied) = snapshot(&mut db)?;
        if view_revision(&new, &applied) != wanted {
            return Err("post-write verification failed".into());
        }
        image(&new, false).map(|_| ())
    });
    if let Err(err) = result {
        commit(&mut db.file, &pages, true).map_err(|_| "recovery required")?;
        fs::remove_file(j).map_err(io)?;
        return Err(err);
    }
    fs::remove_file(j).map_err(io)?;
    Ok(json!({"pages":pages.len(),"revision":wanted,"applied":revision(&base)}))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn key_rejects_unknown_collation_and_oversize_names() {
        assert_eq!(key("a.1").unwrap(), [39, 9, 20, 1, 7, 0, 16]);
        for invalid in ["", "Ё", "A", "/", &"x".repeat(129)] {
            assert!(key(invalid).is_err());
        }
    }

    #[test]
    fn refuses_unknown_index_or_storage() {
        let mut data = vec![0; ROW * 3];
        let mut blob = vec![0; 512];
        for n in [0, 8192, 8193, 16384, 24576] {
            assert!(fill(&mut data, &mut blob, &mut vec![0; n], 8192, &Map::new()).is_err());
        }
    }

    // Generate an empty catalog and the three preallocated CONFIGSAVE objects.
    #[cfg(windows)]
    fn test_storage() -> Vec<u8> {
        const PS: usize = 8192;
        let mut b = vec![0; 12 * PS];
        b[..12].copy_from_slice(b"1CDBMSV8\x08\x03\x08\x00");
        write32(&mut b, 12, 12);
        write32(&mut b, 20, PS);
        for (id, len) in [(2, PS), (4, 3 * ROW), (6, PS), (8, 3 * PS)] {
            let offset = id * PS;
            b[offset..offset + 2].copy_from_slice(b"\x1c\xfd");
            b[offset + 16..offset + 24].copy_from_slice(&(len as u64).to_le_bytes());
            for i in 0..len.div_ceil(PS) {
                write32(&mut b, offset + 24 + i * 4, id + 1 + i);
            }
        }
        let mut catalog = [0; 44];
        catalog[..5].copy_from_slice(b"ru_RU");
        write32(&mut catalog, 32, 2);
        write32(&mut catalog, 36, 2);
        write32(&mut catalog, 40, 3);
        let config = r#"{"CONFIG",{"Fields"},{"Files",0,0,0}}"#;
        let save = concat!(
            r#"{"CONFIGSAVE",{"Fields",{"FILENAME","NVC",0,128,0,"CS"},"#,
            r#"{"CREATION","DT",0,0,0,"CS"},{"MODIFIED","DT",0,0,0,"CS"},"#,
            r#"{"ATTRIBUTES","N",0,4,0,"CS"},{"DATASIZE","N",0,20,0,"CS"},"#,
            r#"{"BINARYDATA","I",0,0,0,"CS"},{"PARTNO","N",0,10,0,"CS"}},{"Files",4,6,8}}"#
        );
        for (first, payload) in [
            (1, catalog.as_slice()),
            (2, config.as_bytes()),
            (3, save.as_bytes()),
        ] {
            for (i, chunk) in payload.chunks(250).enumerate() {
                let at = 3 * PS + 256 * (first + i);
                if (i + 1) * 250 < payload.len() {
                    write32(&mut b, at, first + i + 1);
                }
                write16(&mut b, at + 4, chunk.len());
                b[at + 6..at + 6 + chunk.len()].copy_from_slice(chunk);
            }
        }
        for i in 0..3 {
            b[5 * PS + i * ROW] = 1;
        }
        write32(&mut b, 9 * PS + 4, 1);
        write32(&mut b, 10 * PS, 2);
        write16(&mut b, 10 * PS + 4, 392);
        write16(&mut b, 10 * PS + 6, 128);
        b[11 * PS..].copy_from_slice(&leaf(PS, &[]).unwrap());
        b
    }

    #[cfg(windows)]
    #[test]
    fn interrupted_write() {
        let dir = std::env::temp_dir().join(format!("cf-journal-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        let file = dir.join("1Cv8.1CD");
        fs::write(&file, test_storage()).unwrap();
        // Precondition failures must occur before the input CF is accessed.
        let input = dir.join("missing.cf");
        assert!(!pending(&file));
        let original = Sha256::digest(fs::read(&file).unwrap());
        assert!(import(&file, &input, "wrong")
            .unwrap_err()
            .contains("stale"));
        {
            let mut db = Database::from_handle(exclusive(&file).unwrap()).unwrap();
            assert!(Database::open(&file).is_err());
            let entry = Entry {
                name: "root".into(),
                created: 0,
                modified: 0,
                data: vec![42; 500],
            };
            let changes = Map::from([(entry.name.clone(), entry)]);
            let mut pages = prepare(&mut db, &changes).unwrap();
            assert!(pages.len() > 1);
            let mut bytes = transaction_image(&file, &mut db, &pages).unwrap();
            let mut log = OpenOptions::new()
                .create_new(true)
                .write(true)
                .open(side(&file))
                .unwrap();
            log.write_all(&bytes).unwrap();
            log.sync_all().unwrap();
            bytes[100] ^= 1;
            assert!(recovery_pages(&file, &mut db, &bytes).is_err());
            pages.pop_last();
            commit(&mut db.file, &pages, false).unwrap();
        }
        assert!(pending(&file));
        assert!(import(&file, &input, "wrong")
            .unwrap_err()
            .contains("recovery required"));
        recover(&file).unwrap();
        assert!(!pending(&file));
        assert_eq!(original, Sha256::digest(fs::read(&file).unwrap()));
        fs::remove_file(&file).unwrap();
        fs::remove_dir(&dir).unwrap();
    }
}
