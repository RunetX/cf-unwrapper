//! Внешний источник данных и его таблицы. Таблица хранится в собственной записи,
//! поле — внутри таблицы. В именах генерируемых типов нет сегмента `.Table.`.

use super::classes::{md_refs, props, P};
use super::classes_refs::{characteristics, fields, CREATE_ON_INPUT, DATA_GET_MODE, EDIT_TYPE, HISTORY_ON_INPUT, LOCK, SEARCH_MODE};
use super::common::*;
use super::w::W;
use crate::brace::Node;
use crate::meta::{Config, Item};

const SOURCE: &[(&str, P)] = &[("DataLockControlMode", P::Tok(&[1, 9], LOCK))];

const TABLE: &[(&str, P)] = &[
    ("TableType", P::Tok(&[1, 43], &[("0", "Table")])),
    ("NameInDataSource", P::Str(&[1, 17])),
    ("ExpressionInDataSource", P::Const("")),
    ("TableDataType", P::Tok(&[1, 16], &[("0", "ObjectData"), ("1", "NonobjectData")])),
    ("KeyFields", P::Custom(|w, x, n| md_refs(w, "KeyFields", "xr:Field", &[], x, n.at(&[1, 18])))),
    ("PresentationField", P::Ref(&[1, 19])),
    ("ParentField", P::Ref(&[1, 38])),
    ("UnfilledParentValue", P::Custom(|w, x, n| value(w, x, "UnfilledParentValue", n.at(&[1, 39])))),
    ("Characteristics", P::Custom(|w, x, n| characteristics(w, x, n.at(&[1, 32])))),
    ("UseStandardCommands", P::Bool(&[1, 21])),
    ("QuickChoice", P::Bool(&[1, 20])),
    ("InputByString", P::Custom(|w, x, n| fields(w, x, "InputByString", n, &[1, 33]))),
    ("CreateOnInput", P::Tok(&[1, 40], CREATE_ON_INPUT)),
    ("SearchStringModeOnInputByString", P::Tok(&[1, 41, 0], SEARCH_MODE)),
    ("ChoiceDataGetModeOnInputByString", P::Tok(&[1, 41, 2], DATA_GET_MODE)),
    ("ChoiceHistoryOnInput", P::Tok(&[1, 42], HISTORY_ON_INPUT)),
    ("DefaultObjectForm", P::Ref(&[1, 26])),
    ("DefaultRecordForm", P::Ref(&[1, 25])),
    ("DefaultListForm", P::Ref(&[1, 24])),
    ("DefaultChoiceForm", P::Ref(&[1, 23])),
    ("ObjectPresentation", P::Ml(&[1, 34])),
    ("ExtendedObjectPresentation", P::Ml(&[1, 35])),
    ("RecordPresentation", P::Ml(&[1, 27])),
    ("ExtendedRecordPresentation", P::Ml(&[1, 28])),
    ("ListPresentation", P::Ml(&[1, 29])),
    ("ExtendedListPresentation", P::Ml(&[1, 30])),
    ("Explanation", P::Ml(&[1, 31])),
    ("IncludeHelpInContents", P::Bool(&[1, 22])),
    ("ReadOnly", P::Bool(&[1, 45])),
    ("TransactionsIsolationLevel", P::Tok(&[1, 46], &[("0", "Auto")])),
    ("DataVersionField", P::Ref(&[1, 47])),
    ("EditType", P::Tok(&[1, 48], EDIT_TYPE)),
    ("BasedOn", P::Custom(|w, x, n| md_refs(w, "BasedOn", "xr:Item", &[("xsi:type", "xr:MDObjectRef")], x, n.at(&[1, 49])))),
    ("DataLockFields", P::Custom(|w, x, n| fields(w, x, "DataLockFields", n, &[1, 50]))),
    ("DataLockControlMode", P::Tok(&[1, 51], LOCK)),
];

pub(super) fn table(class: &str) -> Option<&'static [(&'static str, P)]> {
    match class {
        "ExternalDataSource" => Some(SOURCE),
        "Table" => Some(TABLE),
        _ => None,
    }
}

fn field(w: &mut W, x: &Index, node: &Node) -> Option<()> {
    let h = head(node)?;
    let block = node.get(1)?;
    w.open("Field", &[("uuid", h.get(1)?.get(2)?.atom()?)]);
    w.open("Properties", &[]);
    name_synonym_comment(w, h);
    for tag in [
        "Type", "PasswordMode", "Format", "EditFormat", "ToolTip", "MarkNegatives", "Mask", "MultiLine", "ExtendedEdit",
        "MinValue", "MaxValue", "FillFromFillingValue", "FillValue", "FillChecking", "ChoiceParameterLinks", "ChoiceParameters",
        "QuickChoice", "CreateOnInput", "ChoiceHistoryOnInput", "ChoiceForm",
    ] {
        super::attr::prop(w, x, block, tag);
    }
    w.text("NameInDataSource", string(node, &[2]));
    bool_at(w, "ReadOnly", node, &[3]);
    bool_at(w, "AllowNull", node, &[4]);
    w.end();
    w.end();
    Some(())
}

pub(super) fn descriptor(cfg: &Config, x: &Index, class: &str, it: &Item) -> Option<Vec<u8>> {
    let root = object_brace(cfg, it)?;
    let id = &it.header.id;
    let name = match class {
        "Table" => {
            // Версия 11: только физическая таблица (без пользовательского выражения и команд).
            if atom(&root, &[1, 0]) != "11" || atom(&root, &[1, 43]) != "0" || atom(&root, &[5, 1]) != "0" {
                return None;
            }
            let (source, table) = x.full.get(id)?.strip_prefix("ExternalDataSource.")?.split_once(".Table.")?;
            format!("{source}.{table}")
        }
        "ExternalDataSource" => {
            // Отдельные коллекции функций и кубов источника не обслуживаем.
            if atom(&root, &[1, 0]) != "2" || atom(&root, &[3, 1]) != "0" || atom(&root, &[4, 1]) != "0" {
                return None;
            }
            it.header.name.clone()
        }
        _ => return None,
    };
    let mut w = W::metadata();
    w.open(class, &[("uuid", id)]);
    internal_info(&mut w, class, id, &name, &root);
    w.open("Properties", &[]);
    name_synonym_comment(&mut w, head(&root)?);
    props(&mut w, x, &root, table(class)?);
    w.end();
    w.open("ChildObjects", &[]);
    if class == "Table" {
        for f in root.get(6)?.list().get(2..)? {
            field(&mut w, x, f.get(0)?)?;
        }
    }
    for ch in it.children.iter().filter(|c| matches!(c.kind, "Table" | "Form" | "Template")) {
        w.text(ch.kind, &ch.header.name);
    }
    w.end();
    Some(w.finish())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::brace::Doc;
    use crate::container::{deflate, Entry};
    use crate::xml::imp::{desc, dom, index, tpl};
    use std::path::Path;

    fn id(number: u32) -> String {
        format!("00000000-0000-0000-0000-{number:012x}")
    }

    // Собственная мини-конфигурация. $N — синтетический UUID с номером N.
    fn entry(name: &str, record: &str) -> Entry {
        let n = tpl::fill(record, &mut |q| Ok(vec![tpl::a(id(q.parse().unwrap()))])).unwrap();
        let text = Doc::new(true, vec![n]).write().unwrap();
        Entry { name: name.into(), created: 0, modified: 0, data: deflate(text.as_bytes()) }
    }

    fn sample() -> Config {
        let source = r#"{1,{2,{0,{3,{1,0,$2},"Warehouse",{0},"",0,0,$0,0}},$10,$11,$12,$13,$14,$15,0,1},3,
            {2bb208ca-e441-4023-9ab9-32a7807a85d0,0},{a98a108a-49a0-4dcf-bfd0-aa4b89eeb3f5,0},
            {e3403acd-1c95-421b-87e4-4dfa29d38b52,1,$3}}"#;
        let table = r##"{1,{11,{0,{3,{1,0,$3},"Product",{0},"",0,0,$0,0}},
            $20,$21,$22,$23,$24,$25,$26,$27,$28,$29,$30,$31,$32,$33,0,"dbo.Products",
            {0,1,{"#",157fa490-4ce9-11d4-9415-008048da11f9,{1,$4}}},$4,1,1,0,$0,$5,$0,$0,
            {1,"ru","Запись"},{0},{0},{0},{0},{0,{0}},{1,{0,1,{"#",60ea359f-3a6e-48bb-8e71-d2a457572918,{0,$4}}}},
            {1,"ru","Товар"},{0},$34,$35,$0,{"U"},1,{2,2,1},1,0,{0,"","",{0,0,0}},1,0,$0,1,{0,0},{1,{0,0}},1},4,
            {17816ebc-4068-496e-adc4-8879945a832f,1,$5},{3daea016-69b7-4ed4-9453-127911372fe6,0},
            {5bb6f09e-5d80-41f6-8070-9faa4d15b69b,0},{c7075688-01c1-41ba-bd1c-1023c8189079,1,
            {{1,{27,{2,{3,{1,0,$4},"Sku",{0},"",0,0,$0,0},{"Pattern",{"S",42,1}}},0,{0},{0},0,"",0,{"U"},{"U"},
            0,$0,2,0,{5006,0},{3,0,0},{0,0},0,{0},{"S",""},0,0,0},"sku_code",0,1},0}}}"##;
        let entries = vec![
            entry("root", "{2,$1,0}"),
            entry(&id(1), "{1,{5274d9fc-9c3a-4a71-8f5e-a0db8ab23de5,1,$2}}"),
            entry(&id(2), source),
            entry(&id(3), table),
            entry(&id(5), r#"{1,{13,{3,{1,0,$5},"List",{0},"",0,0,$0,0},0,1,{0}},0}"#),
        ];
        Config::from_entries(entries, vec![]).unwrap()
    }

    #[test]
    fn external_table_round_trip_220() {
        let cfg = sample();
        let x = Index::new(&cfg);
        let source = &cfg.groups[0].items[0];
        let table = &source.children[0];
        let full = "ExternalDataSource.Warehouse.Table.Product";
        assert_eq!(x.name(&id(4)), format!("{full}.Field.Sku"));
        assert_eq!(x.types[&id(30)], "ExternalDataSourceTableRef.Warehouse.Product");
        let fmt = crate::xml::down::Format::load("2.20").unwrap();
        let xml = |it: &Item| {
            let bytes = descriptor(&cfg, &x, it.kind, it).unwrap();
            String::from_utf8(fmt.down(Path::new("metadata.xml"), &bytes).unwrap()).unwrap()
        };
        let (s, t) = (xml(source), xml(table));
        assert!(t.contains(&format!("<DefaultListForm>{full}.Form.List</DefaultListForm>")));
        assert!(t.contains(&format!("<xr:Field>{full}.Field.Sku</xr:Field>")));
        assert!(t.contains("<NameInDataSource>sku_code</NameInDataSource>"));
        assert!(t.contains("<QuickChoice>true</QuickChoice>"));
        assert!(t.contains("<IncludeHelpInContents>false</IncludeHelpInContents>"));
        assert!(!t.contains("UseAlternationRowColor"));
        let conf = dom::parse("<MetaDataObject version=\"2.20\"><Configuration><ChildObjects><ExternalDataSource>Warehouse</ExternalDataSource></ChildObjects></Configuration></MetaDataObject>").unwrap();
        let form = format!("<MetaDataObject><Form uuid=\"{}\"/></MetaDataObject>", id(5));
        let y = index::Index::build_from(&conf, &|p| Some(match p {
            "ExternalDataSources/Warehouse.xml" => s.as_bytes().to_vec(),
            "ExternalDataSources/Warehouse/Tables/Product.xml" => t.as_bytes().to_vec(),
            "ExternalDataSources/Warehouse/Tables/Product/Forms/List.xml" => form.as_bytes().to_vec(),
            _ => return None,
        })).unwrap();
        assert_eq!(y.attr_types[&format!("{full}.Field.Sku")], ["xs:string"]);
        assert_eq!(y.types["ExternalDataSourceTableRef.Warehouse.Product"], (id(30), id(31)));
        for (it, text, name) in [(source, &s, None), (table, &t, Some(full))] {
            let got = desc::record(&dom::parse(text).unwrap(), it.kind, None, name, &y).unwrap().unwrap();
            let src = &cfg.entries[*cfg.index.get(&it.header.id).unwrap()];
            assert_eq!(got, crate::container::content(src));
        }
        let bad = t.replace("<ExpressionInDataSource/>", "<ExpressionInDataSource>unknown</ExpressionInDataSource>");
        assert!(desc::record(&dom::parse(&bad).unwrap(), "Table", None, Some(full), &y).is_err());
    }
}
