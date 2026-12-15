//! Загрузка внешнего источника и описаний его таблиц. Ссылки на поля и формы
//! разрешаются в том же индексе, что ссылки из прав, подсистем и форм списков.

use super::desc::Obj;
use super::index::Index;
use super::tpl::{a, l, Props};
use crate::brace::Node;

pub(super) const SOURCE: &str = "{1,{2,{0,$H},$gt:Manager,$gv:Manager,$gt:TablesManager,$gv:TablesManager,
    $gt:CubesManager,$gv:CubesManager,0,$P:DataLockControlMode},3,
    {2bb208ca-e441-4023-9ab9-32a7807a85d0,0},
    {a98a108a-49a0-4dcf-bfd0-aa4b89eeb3f5,0},
    $coll:e3403acd-1c95-421b-87e4-4dfa29d38b52:Table}";

pub(super) const TABLE: &str = r#"{1,{11,{0,$H},$gt:Manager,$gv:Manager,$gt:RecordSet,$gv:RecordSet,
    $gt:Record,$gv:Record,$gt:RecordKey,$gv:RecordKey,$gt:Object,$gv:Object,$gt:Ref,$gv:Ref,$gt:List,$gv:List,
    $P:TableDataType,$s:NameInDataSource,$eds_keys,$r:PresentationField,$b:QuickChoice,$b:UseStandardCommands,
    $b:IncludeHelpInContents,$r:DefaultChoiceForm,$r:DefaultListForm,$r:DefaultRecordForm,$r:DefaultObjectForm,
    $m:RecordPresentation,$m:ExtendedRecordPresentation,$m:ListPresentation,$m:ExtendedListPresentation,$m:Explanation,
    $chars,$fields:InputByString,$m:ObjectPresentation,$m:ExtendedObjectPresentation,$gt:RecordManager,$gv:RecordManager,
    $r:ParentField,$eds_parent,$P:CreateOnInput,{$P:SearchStringModeOnInputByString,2,$P:ChoiceDataGetModeOnInputByString},
    $P:ChoiceHistoryOnInput,$P:TableType,$eds_expression,$b:ReadOnly,$P:TransactionsIsolationLevel,$r:DataVersionField,
    $P:EditType,$mdl:BasedOn,$fields:DataLockFields,$P:DataLockControlMode},4,
    $coll:17816ebc-4068-496e-adc4-8879945a832f:Form,$coll:3daea016-69b7-4ed4-9453-127911372fe6:Template,
    {5bb6f09e-5d80-41f6-8070-9faa4d15b69b,0},$eds_fields}"#;

pub(super) fn fields(x: &Index, o: &Obj) -> Result<Node, String> {
    let mut nodes = vec![a("c7075688-01c1-41ba-bd1c-1023c8189079"), a("0")];
    for f in o.children("Field") {
        let p = Props { el: f.req("Properties")?, x, id: f.req_attr("uuid")? };
        let body = l(vec![a("1"), super::attr::block(&p, o.full)?, p.string("NameInDataSource")?, p.bool("ReadOnly")?, p.bool("AllowNull")?]);
        nodes.push(l(vec![body, a("0")]));
    }
    nodes[1] = a((nodes.len() - 2).to_string());
    Ok(l(nodes))
}
