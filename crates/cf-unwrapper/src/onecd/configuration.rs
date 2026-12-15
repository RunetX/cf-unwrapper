//! Read configuration records independently of application tables.
use super::{Database, Field, Result as DbResult, Table};
use crate::{
    brace::Doc,
    container::{self, Entry, Width},
    meta::Config,
    xml,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::OpenOptions,
    io::{Read, Write},
    path::Path,
};

pub(super) type Map = BTreeMap<String, Entry>;
pub(super) fn hex(data: &[u8]) -> String {
    data.iter().map(|b| format!("{b:02x}")).collect()
}
fn field<'a>(t: &'a Table, n: &str) -> DbResult<&'a Field> {
    t.fields
        .iter()
        .find(|f| f.name.eq_ignore_ascii_case(n))
        .ok_or_else(|| format!("unsupported {} field {n}", t.name))
}
pub(super) fn table(db: &Database, name: &str) -> DbResult<Table> {
    db.tables
        .iter()
        .find(|t| t.name.eq_ignore_ascii_case(name))
        .cloned()
        .ok_or_else(|| format!("missing {name}"))
}
fn num(bytes: &[u8]) -> DbResult<usize> {
    let mut s = hex(bytes);
    if bytes.len() != 3 && s.pop() != Some('0') {
        return Err("invalid numeric padding".into());
    }
    s.strip_prefix('1')
        .and_then(|n| n.parse().ok())
        .ok_or("invalid packed number".into())
}
fn ticks(d: &[u8]) -> u64 {
    if d.len() != 7 {
        return 0;
    }
    let n = |i: usize| u64::from(d[i] >> 4) * 10 + u64::from(d[i] & 15);
    let y = 100 * n(0) + n(1);
    let m = n(2);
    if !(1..=12).contains(&m) || y == 0 || n(3) == 0 {
        return 0;
    }
    let b = y - 1;
    let days = b * 365 + b / 4 - b / 100
        + b / 400
        + [0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334][m as usize - 1]
        + n(3)
        - 1
        + u64::from(m > 2 && y % 4 == 0 && (y % 100 != 0 || y % 400 == 0));
    (((days * 24 + n(4)) * 60 + n(5)) * 60 + n(6)) * 10000
}
pub(super) fn records(db: &mut Database, name: &str) -> DbResult<Map> {
    let t = table(db, name)?;
    let mut parts = BTreeMap::new();
    for row in db.rows(&t)? {
        let bytes = |k: &str| {
            Database::field_bytes(&row, field(&t, k)?)?
                .ok_or("NULL configuration field".to_string())
        };
        let id = Database::string(&row, field(&t, "FILENAME")?)?.ok_or("empty filename")?;
        if id.is_empty() || id.contains(['/', '\\', ':', '\0']) || id == "." || id == ".." {
            return Err("unsafe record name".into());
        }
        let part = num(bytes("PARTNO")?)?;
        let size = num(bytes("DATASIZE")?)?;
        let attr = num(bytes("ATTRIBUTES")?)?;
        let data = db
            .blob_field(&t, &row, field(&t, "BINARYDATA")?)?
            .unwrap_or_default();
        let entry = Entry {
            name: id.clone(),
            created: ticks(bytes("CREATION")?),
            modified: ticks(bytes("MODIFIED")?),
            data,
        };
        if parts.insert((id, part), (entry, size, attr)).is_some() {
            return Err(format!("duplicate record in {name}"));
        }
    }
    let mut out = Map::new();
    let mut lengths = BTreeMap::new();
    let mut next = 0;
    for ((id, p), (e, size, attr)) in parts {
        if attr != 0 {
            return Err(format!("unsupported {name} attribute {attr}"));
        }
        if p == 0 {
            next = 1;
            lengths.insert(id.clone(), size);
            out.insert(id, e);
        } else {
            if p != next {
                return Err("non-contiguous part numbers".into());
            }
            next += 1;
            out.get_mut(&id)
                .ok_or("missing first part")?
                .data
                .extend(e.data)
        }
    }
    for (id, n) in lengths {
        if out[&id].data.len() != n {
            return Err(format!("incomplete record {id}"));
        }
    }
    Ok(out)
}
fn unpack(e: &Entry) -> DbResult<String> {
    let mut raw = String::new();
    flate2::read::DeflateDecoder::new(&e.data[..])
        .take(64 * 1024 * 1024)
        .read_to_string(&mut raw)
        .map_err(|e| e.to_string())?;
    Ok(raw.trim_start_matches('\u{feff}').to_owned())
}
pub(super) fn deleted(map: &Map) -> DbResult<BTreeSet<String>> {
    let mut result = BTreeSet::new();
    if let Some(entry) = map.get("deleted") {
        let doc = Doc::parse(&format!("{{{}}}", unpack(entry)?))?;
        let nodes = doc.roots[0].list();
        let count = nodes
            .first()
            .and_then(|n| n.atom())
            .and_then(|s| s.parse::<usize>().ok())
            .ok_or("invalid deleted record")?;
        if nodes.len() != 1 + 2 * count.min(nodes.len()) {
            return Err("invalid deletion count".into());
        }
        for pair in nodes[1..].chunks_exact(2) {
            if pair[1].atom() != Some("1") {
                return Err("unknown deletion kind".into());
            }
            result.insert(pair[0].str().ok_or("invalid deleted name")?.to_owned());
        }
    }
    Ok(result)
}
pub(super) fn overlay(base: &Map, changes: Map) -> DbResult<Map> {
    let mut main = base.clone();
    for id in deleted(&changes)? {
        main.remove(&id);
    }
    main.extend(changes);
    Ok(main)
}
pub(super) fn revision(m: &Map) -> String {
    let mut h = Sha256::new();
    for (id, e) in m {
        h.update(id.as_bytes());
        h.update([0]);
        h.update(Sha256::digest(&e.data));
    }
    hex(&h.finalize())
}
pub(super) fn view_revision(main: &Map, db: &Map) -> String {
    hex(&Sha256::digest(format!(
        "{}:{}",
        revision(main),
        revision(db)
    )))
}
pub(super) fn image(map: &Map, extension: bool) -> DbResult<Vec<u8>> {
    let entries = map.values().cloned().collect::<Vec<_>>();
    let bytes = if extension {
        container::write(&entries)
    } else {
        [
            include_bytes!("../xml/imp/part0/part0.cf").as_slice(),
            &container::write_as(&entries, Width::W64),
        ]
        .concat()
    };
    Config::open(&bytes)?;
    Ok(bytes)
}
#[derive(Default)]
struct Extension {
    applied: Map,
    main: Map,
}
fn extensions(db: &mut Database) -> DbResult<BTreeMap<String, Extension>> {
    let mut out = BTreeMap::new();
    if !db.tables.iter().any(|t| t.name == "CONFIGCAS") {
        return Ok(out);
    }
    let cas = records(db, "CONFIGCAS")?;
    let save = records(db, "CONFIGCASSAVE")?;
    if cas.is_empty() && save.is_empty() {
        return Ok(out);
    }
    let info = table(db, "_EXTENSIONSINFO")?;
    let mut used = BTreeSet::new();
    for row in db.rows(&info)? {
        let name = Database::string(&row, field(&info, "_EXTNAME")?)?.ok_or("no extension name")?;
        let id =
            hex(Database::field_bytes(&row, field(&info, "_IDRREF")?)?
                .ok_or("invalid extension id")?);
        if id.len() != 32 {
            return Err("invalid extension identifier".into());
        }
        let prefix = format!(
            "{}-{}-{}-{}-{}__",
            &id[24..],
            &id[20..24],
            &id[16..20],
            &id[..4],
            &id[4..16]
        );
        let saved = save
            .iter()
            .filter_map(|(key, value)| {
                let record = key.strip_prefix(&prefix)?;
                used.insert(key);
                Some((
                    record.to_string(),
                    Entry {
                        name: record.to_string(),
                        ..value.clone()
                    },
                ))
            })
            .collect::<Map>();
        let mut applied = Map::new();
        let real = db
            .blob_field(&info, &row, field(&info, "_EXTENSIONZIPPEDINFO")?)?
            .unwrap_or_default();
        if real.get(4..24).is_some_and(|x| cas.contains_key(&hex(x))) {
            let key = hex(&real[4..24]);
            let ci = &cas[&key];
            if hex(&xml::common::sha1(&ci.data)) != key {
                return Err("invalid configinfo hash".into());
            }
            applied.insert(
                "configinfo".into(),
                Entry {
                    name: "configinfo".into(),
                    ..ci.clone()
                },
            );
            let manifest = Doc::parse(&unpack(ci)?)?;
            let list = manifest
                .roots
                .get(2)
                .ok_or("no extension file list")?
                .list();
            if list.first().and_then(|n| n.atom()?.parse::<usize>().ok()) != Some(list.len() / 2)
                || list.len() % 2 == 0
            {
                return Err("invalid extension file count".into());
            }
            for pair in list[1..].chunks_exact(2) {
                let id = pair[0].str().ok_or("invalid extension filename")?;
                let hash = xml::base64(pair[1].atom().ok_or("invalid extension reference")?)?;
                let src = cas.get(&hex(&hash)).ok_or("missing extension record")?;
                if xml::common::sha1(&src.data).as_slice() != hash {
                    return Err("invalid extension hash".into());
                }
                applied.insert(
                    id.to_owned(),
                    Entry {
                        name: id.to_owned(),
                        ..src.clone()
                    },
                );
            }
        } else if saved.is_empty() || !cas.is_empty() {
            return Err(format!("unresolved extension {name}"));
        }
        let main = overlay(&applied, saved)?;
        if out.insert(name, Extension { applied, main }).is_some() {
            return Err("duplicate extension".into());
        }
    }
    if used.len() != save.len() {
        return Err("unaccounted extension changes".into());
    }
    Ok(out)
}
pub(super) fn snapshot(db: &mut Database) -> DbResult<(Map, Map)> {
    let db_cfg = records(db, "CONFIG")?;
    let main = overlay(&db_cfg, records(db, "CONFIGSAVE")?)?;
    Ok((main, db_cfg))
}
fn change_names(a: &Map, b: &Map) -> Vec<String> {
    a.keys()
        .chain(b.keys())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .filter(|k| a.get(*k).map(|v| &v.data) != b.get(*k).map(|v| &v.data))
        .cloned()
        .collect()
}
pub(super) fn execute(a: &[String]) -> DbResult<Value> {
    let cmd = a.first().ok_or("missing command")?.as_str();
    let file = Path::new(a.get(1).ok_or("missing 1CD file")?);
    if cmd == "db-recover" && a.len() == 2 {
        return super::journal::recover(file);
    }
    if cmd == "db-import" && a.len() == 4 {
        return super::journal::import(file, Path::new(&a[2]), &a[3]);
    }
    if super::journal::pending(file) {
        return Err("recovery required".into());
    }
    let mut db = Database::open(file)?;
    if super::journal::pending(file) {
        return Err("recovery required".into());
    }
    if cmd == "db-extensions" && a.len() == 2 {
        let ext = extensions(&mut db)?;
        return Ok(
            json!({"extensions":ext.iter().map(|(name,e)|json!({"name":name,"revision":revision(&e.main),"applied":revision(&e.applied),"pending":!change_names(&e.applied,&e.main).is_empty()})).collect::<Vec<_>>() }),
        );
    }
    let (main, applied) = snapshot(&mut db)?;
    if cmd == "db-export" || cmd == "db-config" {
        let part = a
            .get(2)
            .ok_or("choose main, applied, ext:NAME or applied:NAME")?;
        let ext;
        let map = match part.as_str() {
            "main" => &main,
            "applied" => &applied,
            _ => {
                let (kind, name) = part.split_once(':').ok_or("unknown view")?;
                ext = extensions(&mut db)?;
                let e = ext.get(name).ok_or("extension not found")?;
                match kind {
                    "ext" => &e.main,
                    "applied" => &e.applied,
                    _ => return Err("unknown view".into()),
                }
            }
        };
        let bytes = image(map, part.contains(':'))?;
        if let Some(dst) = a.get(3) {
            if a.len() != 4
                || !dst
                    .to_lowercase()
                    .ends_with(if part.contains(':') { ".cfe" } else { ".cf" })
            {
                return Err("use a new CF or CFE path".into());
            }
            let mut f = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(dst)
                .map_err(|e| e.to_string())?;
            f.write_all(&bytes)
                .and_then(|_| f.sync_all())
                .map_err(|e| e.to_string())?;
        } else if cmd == "db-export" {
            return Err("missing output".into());
        }
        return Ok(json!({"revision":revision(map),"records":map.len(),"size":bytes.len()}));
    }
    if !matches!(cmd, "db-status" | "db-diff" | "db-verify") || a.len() != 2 {
        return Err("invalid database command".into());
    }
    let changes = change_names(&main, &applied);
    let mut info = json!({"revision":view_revision(&main,&applied),"main":revision(&main),"applied":revision(&applied),"pending":!changes.is_empty(),"records":main.len(),"changed":changes.len(),"storage":db.header().version.to_string()});
    if cmd == "db-diff" {
        info["names"] = json!(changes)
    }
    if cmd == "db-verify" {
        for m in [&main, &applied] {
            image(m, false)?;
        }
        for ext in extensions(&mut db)?.values() {
            image(&ext.main, true)?;
            if !ext.applied.is_empty() {
                image(&ext.applied, true)?;
            }
        }
        info["verified"] = json!(true);
    }
    Ok(info)
}
pub fn command(a: &[String]) -> Result<Value, Value> {
    match execute(a) {
        Ok(mut result) => {
            result["api"] = json!(1);
            Ok(result)
        }
        Err(e) => {
            let code = if e.contains("recovery required") {
                "recovery_required"
            } else if e.contains("stale") {
                "stale"
            } else if e.contains("os error 32") || e.contains("exclusive") {
                "busy"
            } else {
                "unsupported_or_invalid"
            };
            Err(json!({"api":1,"code":code,"error":e}))
        }
    }
}
