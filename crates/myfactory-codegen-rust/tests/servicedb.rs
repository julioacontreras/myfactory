//! El schema de un servicio desde su vocabulario, y el camino de vuelta.

use myfactory_codegen_rust::servicedb::{to_schema, to_vocabulary};
use myfactory_dbschema::{
    Column, ColumnRename, ForeignKey, Index, Level, Rename, Renames, Schema, Table, validate,
};
use myfactory_rules::{Status, ValueType, Vocabulary};

const MODULE: &str = "order-service";
const S: &str = "order_service";

fn vocabulary() -> Vocabulary {
    serde_json::from_value(serde_json::json!({
        "version": "vocabulary/v1",
        "terms": [
            {
                "id": "order",
                "name": "Pedido",
                "description": "Lo que compra un cliente",
                "table": "public.orders",
                "attributes": [
                    {"id": "total", "type": "decimal", "required": true, "column": "total"},
                    {"id": "status", "type": "enum", "values": ["open", "paid"], "required": true},
                    {"id": "customer", "type": "ref", "ref": "customer", "required": true},
                    {"id": "lines", "type": "ref", "ref": "line", "many": true},
                    {"id": "tags", "type": "string", "many": true}
                ],
                "trace": [{"file": "legacy/orders.js", "line": 3}],
                "confidence": "high",
                "status": "extracted"
            },
            {
                "id": "customer",
                "name": "Cliente",
                "attributes": [{"id": "email", "type": "string"}],
                "trace": [],
                "confidence": "high",
                "status": "edited"
            },
            {
                "id": "line",
                "name": "Línea",
                "attributes": [{"id": "qty", "type": "integer", "required": true}],
                "trace": [],
                "confidence": "medium",
                "status": "needs_review"
            }
        ]
    }))
    .unwrap()
}

fn table<'a>(s: &'a Schema, name: &str) -> &'a Table {
    s.table(&format!("{S}.{name}")).unwrap()
}

fn table_mut<'a>(s: &'a mut Schema, name: &str) -> &'a mut Table {
    s.table_mut(S, name).unwrap()
}

fn errors(issues: &[myfactory_dbschema::Issue]) -> Vec<String> {
    issues
        .iter()
        .filter(|i| i.level == Level::Error)
        .map(|i| format!("{}: {}", i.at, i.message))
        .collect()
}

#[test]
fn the_schema_follows_the_generated_tables() {
    let s = to_schema(MODULE, &vocabulary());
    let ids: Vec<String> = s.tables.iter().map(Table::id).collect();
    assert_eq!(
        ids,
        [
            "order_service.customer",
            "order_service.line",
            "order_service.order",
            "order_service.order__lines"
        ]
    );
    let order = table(&s, "order");
    let cols: Vec<(&str, &str, bool)> = order
        .columns
        .iter()
        .map(|c| (c.name.as_str(), c.data_type.as_str(), c.nullable))
        .collect();
    assert_eq!(
        cols,
        [
            ("_key", "text", false),
            ("total", "numeric", false),
            ("status", "order_service.order_status", false),
            ("customer_key", "text", true),
            ("tags", "text[]", false),
        ]
    );
    assert_eq!(order.primary_key, ["_key"]);
    assert_eq!(order.foreign_keys[0].ref_table, "order_service.customer");
    assert_eq!(order.comment.as_deref(), Some("Lo que compra un cliente"));
    let lines = table(&s, "order__lines");
    assert_eq!(lines.primary_key, ["parent_key", "pos"]);
    assert_eq!(lines.foreign_keys[1].ref_table, "order_service.line");
    assert_eq!(s.enums[0].values, ["open", "paid"]);
    assert!(errors(&validate(&s)).is_empty(), "{:?}", validate(&s));
}

#[test]
fn without_changes_the_vocabulary_stays_the_same() {
    let v = vocabulary();
    let s = to_schema(MODULE, &v);
    let r = to_vocabulary(MODULE, &v, &s, &Renames::default());
    assert!(r.issues.is_empty(), "{:?}", r.issues);
    assert_eq!(r.vocabulary, v);
}

#[test]
fn columns_and_tables_become_attributes_and_terms() {
    let v = vocabulary();
    let mut s = to_schema(MODULE, &v);
    // Columna nueva obligatoria y un enum con un valor más.
    table_mut(&mut s, "customer").columns.push(Column {
        name: "born".into(),
        data_type: "date".into(),
        nullable: false,
        ..Default::default()
    });
    s.enums[0].values.push("cancelled".into());
    // Término nuevo con un ref al cliente.
    s.tables.push(Table {
        schema: S.into(),
        name: "invoice".into(),
        columns: vec![
            Column {
                name: "_key".into(),
                data_type: "text".into(),
                nullable: false,
                ..Default::default()
            },
            Column {
                name: "customer_key".into(),
                data_type: "text".into(),
                nullable: true,
                ..Default::default()
            },
        ],
        primary_key: vec!["_key".into()],
        foreign_keys: vec![ForeignKey {
            columns: vec!["customer_key".into()],
            ref_table: format!("{S}.customer"),
            ..Default::default()
        }],
        comment: Some("Factura".into()),
        ..Default::default()
    });
    let r = to_vocabulary(MODULE, &v, &s, &Renames::default());
    assert!(r.issues.is_empty(), "{:?}", r.issues);
    let voc = r.vocabulary;
    let ids: Vec<&str> = voc.terms.iter().map(|t| t.id.as_str()).collect();
    assert_eq!(ids, ["order", "customer", "line", "invoice"]);
    let customer = &voc.terms[1];
    let born = customer.attributes.iter().find(|a| a.id == "born").unwrap();
    assert_eq!(born.value_type, ValueType::Date);
    assert!(born.required);
    let order = &voc.terms[0];
    assert_eq!(order.status, Status::Edited);
    assert_eq!(order.attributes[1].values, ["open", "paid", "cancelled"]);
    // Lo que el schema no dice se conserva.
    assert_eq!(order.name, "Pedido");
    assert_eq!(order.table.as_deref(), Some("public.orders"));
    assert_eq!(order.attributes[0].column.as_deref(), Some("total"));
    let invoice = &voc.terms[3];
    assert_eq!(invoice.status, Status::Edited);
    assert_eq!(invoice.description.as_deref(), Some("Factura"));
    // Una tabla nueva sin columna id lleva su `id` igualmente.
    assert_eq!(invoice.attributes[0].id, "id");
    assert_eq!(invoice.attributes[0].value_type, ValueType::String);
    assert!(invoice.attributes[0].required);
    assert_eq!(invoice.attributes[1].id, "customer");
    assert_eq!(invoice.attributes[1].value_type, ValueType::Ref);
    assert_eq!(invoice.attributes[1].reference.as_deref(), Some("customer"));
    // `line` no cambia: sigue como estaba.
    assert_eq!(voc.terms[2], v.terms[2]);
}

#[test]
fn renames_keep_the_attribute() {
    let v = vocabulary();
    let mut s = to_schema(MODULE, &v);
    // customer → client (tabla), customer_key → client_key, total → amount.
    let c = table_mut(&mut s, "customer");
    c.name = "client".into();
    let o = table_mut(&mut s, "order");
    o.columns[1].name = "amount".into();
    o.columns[3].name = "client_key".into();
    o.foreign_keys[0].columns = vec!["client_key".into()];
    o.foreign_keys[0].ref_table = format!("{S}.client");
    let renames = Renames {
        tables: vec![Rename {
            from: format!("{S}.customer"),
            to: format!("{S}.client"),
        }],
        columns: vec![
            ColumnRename {
                table: format!("{S}.order"),
                from: "total".into(),
                to: "amount".into(),
            },
            ColumnRename {
                table: format!("{S}.order"),
                from: "customer_key".into(),
                to: "client_key".into(),
            },
        ],
        enums: vec![],
    };
    let r = to_vocabulary(MODULE, &v, &s, &renames);
    assert!(r.issues.is_empty(), "{:?}", r.issues);
    let order = &r.vocabulary.terms[0];
    assert_eq!(order.attributes[0].id, "amount");
    assert_eq!(order.attributes[0].column.as_deref(), Some("total"));
    assert_eq!(order.attributes[2].id, "client");
    assert_eq!(order.attributes[2].reference.as_deref(), Some("client"));
    assert_eq!(r.vocabulary.terms[1].id, "client");
    assert_eq!(r.vocabulary.terms[1].name, "Cliente");
}

#[test]
fn what_the_vocabulary_cannot_say_is_an_error() {
    let v = vocabulary();
    let mut s = to_schema(MODULE, &v);
    let o = table_mut(&mut s, "order");
    o.indexes.push(Index {
        name: None,
        columns: vec!["total".into()],
        unique: false,
    });
    o.uniques.push(vec!["total".into()]);
    o.columns.push(Column {
        name: "payload".into(),
        data_type: "jsonb".into(),
        nullable: true,
        ..Default::default()
    });
    o.columns.push(Column {
        name: "note".into(),
        data_type: "character varying(80)".into(),
        nullable: true,
        ..Default::default()
    });
    s.tables.push(Table {
        schema: "public".into(),
        name: "other".into(),
        columns: vec![Column {
            name: "id".into(),
            data_type: "bigint".into(),
            ..Default::default()
        }],
        ..Default::default()
    });
    let r = to_vocabulary(MODULE, &v, &s, &Renames::default());
    let e = errors(&r.issues);
    assert!(e.iter().any(|x| x.contains("UNIQUE")), "{e:?}");
    assert!(e.iter().any(|x| x.contains("índices")), "{e:?}");
    assert!(e.iter().any(|x| x.contains("jsonb")), "{e:?}");
    assert!(e.iter().any(|x| x.starts_with("public.other")), "{e:?}");
    // Un sinónimo se acepta con un aviso.
    assert!(
        r.issues
            .iter()
            .any(|i| i.level == Level::Warning && i.at.ends_with(".note"))
    );
    let note = r.vocabulary.terms[0]
        .attributes
        .iter()
        .find(|a| a.id == "note")
        .unwrap();
    assert_eq!(note.value_type, ValueType::String);
}

#[test]
fn dropping_a_child_table_drops_the_list() {
    let v = vocabulary();
    let mut s = to_schema(MODULE, &v);
    s.tables.retain(|t| t.name != "order__lines");
    let r = to_vocabulary(MODULE, &v, &s, &Renames::default());
    assert!(r.issues.is_empty(), "{:?}", r.issues);
    assert!(
        !r.vocabulary.terms[0]
            .attributes
            .iter()
            .any(|a| a.id == "lines")
    );
}
