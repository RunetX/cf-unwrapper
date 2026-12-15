//! Файлы поставщиков из Ext/ParentConfigurations. Состав и параметры поддержки
//! хранятся в .bin. Поток поставщика привязан к UUID корня, а не приложения.

use crate::brace::{self, is_guid, Node};
use crate::container;
use std::collections::BTreeSet;

pub(super) struct Supplier {
    pub record: String,
    pub file: String,
}

pub(super) fn suppliers(root: &str, info: &[u8]) -> Result<Vec<Supplier>, String> {
    let text = brace::text(info);
    // Остальные варианты ParentConfigurations.bin по-прежнему переносим как есть.
    if !text
        .trim_start_matches(['\u{feff}', '\r', '\n', ' '])
        .starts_with("{6,")
    {
        return Ok(Vec::new());
    }
    let data = brace::parse(&text)?;
    let list = data.list();
    let count = list
        .get(2)
        .and_then(Node::atom)
        .and_then(|s| s.parse::<usize>().ok())
        .ok_or("ParentConfigurations: число поставщиков")?;
    let mut entries = Vec::new();
    let mut names = BTreeSet::new();
    let mut records = BTreeSet::new();
    // За заголовком поставщика идут группы сопоставления объектов и параметры
    // поддержки. UUID из этих групп не сопровождаются версией, поставщиком и именем.
    for fields in list[3..].windows(7) {
        let [Node::Atom(uuid), Node::Atom(_), Node::Atom(config), Node::Str(_), Node::Str(_), Node::Str(name), Node::Atom(n)] =
            fields
        else {
            continue;
        };
        if !is_guid(uuid) || !is_guid(config) || n.parse::<usize>().is_err() {
            continue;
        }
        if !super::safe_name(name)
            || !names.insert(name.to_lowercase())
            || !records.insert(uuid.to_ascii_lowercase())
        {
            return Err(format!(
                "ParentConfigurations: недопустимое или повторное имя/UUID поставщика {name:?}"
            ));
        }
        entries.push(Supplier {
            record: format!("{root}.{uuid}"),
            file: format!("ParentConfigurations/{name}.cf"),
        });
    }
    if entries.len() != count {
        return Err(format!(
            "ParentConfigurations: описано {count} поставщиков, найдено {}",
            entries.len()
        ));
    }
    Ok(entries)
}

pub(super) fn unpack(data: &[u8]) -> Result<Vec<u8>, String> {
    container::inflate(data)
        .filter(|cf| container::is_container(cf))
        .ok_or_else(|| "некорректный сжатый CF поставщика".into())
}

pub(super) fn pack(data: &[u8]) -> Result<Vec<u8>, String> {
    if !container::is_container(data) {
        return Err("неверный заголовок CF поставщика".into());
    }
    compress_cf(data)
}

/// Вложенный CF хранится отдельным потоком DEFLATE. Платформа использует
/// максимальный уровень сжатия и memLevel=9 (обычные обёртки задают 8).
fn compress_cf(src: &[u8]) -> Result<Vec<u8>, String> {
    use libz_sys as z;
    use std::mem::{size_of, MaybeUninit};
    // Заполняем поток за один вызов. Оставляем место для накладных расходов
    // даже для несжимаемых данных и 32-битного uLong.
    if src.len() > (u32::MAX as usize) / 2 {
        return Err("слишком большой файл конфигурации поставщика".into());
    }
    let mut stream = MaybeUninit::<z::z_stream>::zeroed();
    let p = stream.as_mut_ptr();
    // SAFETY: zlib инициализирует нулевой поток, устанавливая свои alloc/free.
    // До инициализации нельзя создавать ссылку на Rust z_stream с нулевыми
    // указателями функций. Адрес потока остаётся неизменным до deflateEnd.
    unsafe {
        let code = z::deflateInit2_(
            p,
            9,
            z::Z_DEFLATED,
            -15,
            9,
            z::Z_DEFAULT_STRATEGY,
            z::zlibVersion(),
            size_of::<z::z_stream>() as i32,
        );
        if code != z::Z_OK {
            return Err(format!("инициализация DEFLATE: {code}"));
        }
        let mut buf = vec![0; z::deflateBound(p, src.len() as _) as usize];
        // zlib только читает next_in. Оба буфера живут до завершения вызова.
        (*p).next_in = src.as_ptr().cast_mut();
        (*p).avail_in = src.len() as u32;
        (*p).next_out = buf.as_mut_ptr();
        (*p).avail_out = buf.len() as u32;
        let code = z::deflate(p, z::Z_FINISH);
        let len = (*p).total_out as usize;
        let end = z::deflateEnd(p);
        if code != z::Z_STREAM_END || end != z::Z_OK {
            return Err(format!("сжатие CF: {code}, {end}"));
        }
        buf.truncate(len);
        Ok(buf)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const A: &str = "11111111-1111-1111-1111-111111111111";
    const B: &str = "22222222-2222-2222-2222-222222222222";

    #[test]
    fn supplier_ids_and_filenames_are_distinct() {
        let item = |id: &str, name: &str| {
            format!(r#"{id},0,{B},"1.2","ООО ""Пример""","{name}",1,1,0,{A},{B},0"#)
        };
        let text = format!("{{6,0,2,{},{}}}", item(A, "База"), item(B, "Дополнение"));
        let files = suppliers(B, text.as_bytes()).unwrap();
        assert_eq!(files.len(), 2);
        assert_eq!(files[0].record, format!("{B}.{A}"));
        assert_eq!(files[1].file, "ParentConfigurations/Дополнение.cf");
        for bad in ["../Наружу", r"..\Имя", "con", "баЗА", ""] {
            assert!(suppliers(B, text.replace("Дополнение", bad).as_bytes()).is_err());
        }
        assert!(suppliers(B, text.replace(A, B).as_bytes()).is_err());
        assert!(suppliers(B, b"{6,0,1}").is_err());
        assert!(suppliers(B, b"{6,0,0}").unwrap().is_empty());
    }

    #[test]
    fn nested_compression_is_raw_deflate() {
        let cf = container::write(&[container::Entry {
            name: "root".into(),
            created: 0,
            modified: 0,
            data: container::deflate(b"{2,0}"),
        }]);
        let stream = pack(&cf).unwrap();
        assert_eq!(unpack(&stream).unwrap(), cf);
        assert!(pack(b"not a CF").is_err());
        assert!(unpack(&container::deflate(b"not a CF")).is_err());
    }
}
