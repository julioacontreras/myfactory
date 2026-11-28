//! Los ficheros del módulo, a partir de la IR.

use std::collections::{BTreeSet, VecDeque};
use std::fmt::Write;

use myfactory_ir::*;
use myfactory_rules::proto::pascal;
use myfactory_rules::{Exposure, HitPolicy, OperationKind, RuleKind};

use crate::expr::{coerce, compile, compile_as};
use crate::names::{crate_name, doc, field_type, ident, quoted, rust_type, variant};
use crate::{File, MARK, Overwrite};

/// Cabecera de los ficheros de Rust generados.
pub(crate) fn header() -> String {
    format!("// {MARK} desde rules/. No se edita: se cambian las reglas y se vuelve a generar.\n")
}

/// Cabecera de los ficheros que se crean una vez y se pueden editar.
fn scaffold_header() -> String {
    format!("// {MARK}. Si lo editas, borra esta línea para que no se vuelva a generar.\n")
}

pub(crate) const PRELUDE: &str = "#![allow(unused_imports, unused_variables, unused_mut, dead_code, clippy::all)]\n\n\
use chrono::{DateTime, NaiveDate, TimeDelta, Utc};\n\
use rust_decimal::Decimal;\n\
use rust_decimal::prelude::ToPrimitive;\n\n\
use super::feel;\n\
use super::types::*;\n";

pub fn files(ir: &Ir, proto: &str) -> Vec<File> {
    let g = |path: &str, content: String| File {
        path: format!("{}/{path}", ir.module),
        content: if path.ends_with(".rs") {
            pretty(&content)
        } else {
            content
        },
        overwrite: Overwrite::Always,
    };
    let s = |path: &str, content: String| File {
        path: format!("{}/{path}", ir.module),
        content,
        overwrite: Overwrite::IfGenerated,
    };
    let api = is_api(ir);
    let mut out = vec![
        g("src/generated/mod.rs", generated_mod(api)),
        g(
            "src/generated/feel.rs",
            include_str!("../runtime/feel.rs").to_owned(),
        ),
        g("src/generated/types.rs", types(ir)),
        g("src/generated/rules.rs", rules(ir)),
        g("src/generated/decisions.rs", decisions(ir)),
        g("src/generated/errors.rs", errors(ir)),
        g(
            "src/generated/store.rs",
            include_str!("../runtime/store.rs").to_owned(),
        ),
        g("src/generated/schema.sql", crate::pg::schema_sql(ir)),
        g("src/generated/pg.rs", crate::pg::pg_rs(ir)),
        g("src/generated/flows.rs", crate::flow::flows(ir)),
        g("src/generated/tests.rs", tests(ir)),
        g(
            "src/generated/tracking.rs",
            include_str!("../runtime/tracking.rs").to_owned(),
        ),
        File {
            overwrite: Overwrite::Stores,
            ..s("src/state.rs", state_rs(ir))
        },
        s("src/ops/mod.rs", ops_mod(ir)),
    ];
    if api {
        // HTTP con axum y su OpenAPI.
        out.extend([
            g("src/generated/http.rs", crate::http::http_rs(ir)),
            g("src/generated/openapi.json", crate::http::openapi_json(ir)),
            s("Cargo.toml", cargo_toml_api(ir)),
            s("src/main.rs", main_rs_api(ir)),
            s("src/lib.rs", lib_rs_api(ir)),
        ]);
    } else {
        // gRPC con tonic y su .proto.
        out.extend([
            g(
                &format!("proto/{}.proto", crate_name(&ir.module)),
                proto.to_owned(),
            ),
            g("src/generated/proto_conv.rs", proto_conv(ir)),
            g("src/generated/grpc.rs", grpc(ir)),
            s("Cargo.toml", cargo_toml(ir)),
            s("build.rs", build_rs(ir)),
            s("src/main.rs", main_rs(ir)),
            s("src/lib.rs", lib_rs(ir)),
            s("src/server.rs", server_rs(ir)),
        ]);
    }
    // Lo que escribe el programador: la operación entera si no tiene flujo,
    // o solo sus pasos `call`.
    for op in rpcs(ir) {
        let content = match &op.flow {
            None if api => api_op_stub(op),
            None => op_stub(op),
            Some(f) if !f.hooks.is_empty() => crate::flow::hooks_stub(op, f),
            Some(_) => continue,
        };
        out.push(File {
            path: format!("{}/src/ops/{}.rs", ir.module, op.fn_name),
            content,
            overwrite: Overwrite::IfMissing,
        });
    }
    out
}

/// Operaciones con código del programador en `crate::ops`.
fn with_ops(ir: &Ir) -> impl Iterator<Item = &OperationIr> {
    rpcs(ir).filter(|o| o.flow.as_ref().is_none_or(|f| !f.hooks.is_empty()))
}

/// Tipos de la petición y la respuesta: en un service, de las operaciones
/// con flujo (las demás usan los mensajes del .proto); en una api, de todas.
fn flow_types(ir: &Ir) -> Vec<TypeDef> {
    let api = is_api(ir);
    rpcs(ir)
        .filter(|o| api || o.flow.is_some())
        .flat_map(|o| {
            let (a, b) = op_types(o);
            [a, b]
        })
        .collect()
}

/// Formatea un fichero de Rust generado (como rustfmt, sin depender de él):
/// la cabecera con la marca se conserva; el resto se reescribe con
/// `prettyplease`. Si no se puede analizar, se deja como está.
fn pretty(content: &str) -> String {
    let (head, body) = content.split_once('\n').unwrap_or((content, ""));
    match syn::parse_file(body) {
        Ok(file) => format!("{head}\n{}", spaced(&prettyplease::unparse(&file))),
        Err(_) => content.to_owned(),
    }
}

/// Una línea en blanco antes de cada elemento de primer nivel (`prettyplease`
/// no las pone), salvo entre `use` seguidos y tras sus docs y atributos.
fn spaced(code: &str) -> String {
    const ITEM: &[&str] = &[
        "///", "#[", "pub ", "fn ", "impl", "mod ", "use ", "struct ", "enum ", "const ",
        "static ", "trait ", "type ",
    ];
    let mut out = String::with_capacity(code.len() + code.len() / 20);
    let mut prev = "";
    for line in code.lines() {
        let item = ITEM.iter().any(|p| line.starts_with(p));
        let attached = prev.starts_with("///") || prev.starts_with("#[");
        let uses = prev.starts_with("use ") && line.starts_with("use ");
        if item && !prev.is_empty() && !attached && !uses {
            out.push('\n');
        }
        out.push_str(line);
        out.push('\n');
        prev = line;
    }
    out
}

/// Operaciones del módulo que se llaman (no los eventos): los `rpc` de un
/// service o los endpoints de una api.
pub(crate) fn rpcs(ir: &Ir) -> impl Iterator<Item = &OperationIr> {
    ir.operations
        .iter()
        .filter(|o| o.kind != OperationKind::Event)
}

/// Es un módulo `api`: sus operaciones tienen ruta HTTP.
pub(crate) fn is_api(ir: &Ir) -> bool {
    ir.operations.iter().any(|o| o.http.is_some())
}

/// Petición y respuesta de una operación como tipos del dominio: las de su
/// flujo o, sin flujo, con sus campos.
pub(crate) fn op_types(op: &OperationIr) -> (TypeDef, TypeDef) {
    if let Some(f) = &op.flow {
        return (f.request.clone(), f.response.clone());
    }
    let def = |suffix: &str, fields: &[FieldDef]| TypeDef {
        term: format!("{}_{}", op.fn_name, suffix.to_ascii_lowercase()),
        name: format!("{}{suffix}", op.id),
        doc: format!(
            "{} de {}.",
            if suffix == "Request" {
                "Petición"
            } else {
                "Respuesta"
            },
            op.id
        ),
        fields: fields.to_vec(),
    };
    (def("Request", &op.input), def("Response", &op.output))
}

fn generated_mod(api: bool) -> String {
    let mut s = header();
    s.push_str(
        "//! Lo que sale de las reglas sin LLM: tipos, reglas, decisiones, errores,\n\
         //! repositorios, flujos y el servidor (gRPC o HTTP). Las operaciones\n\
         //! (`crate::ops`) lo usan.\n\n",
    );
    let mut mods = vec![
        "decisions",
        "errors",
        "feel",
        "flows",
        "pg",
        "rules",
        "store",
        "tracking",
        "types",
    ];
    if api {
        mods.push("http");
    } else {
        mods.extend(["grpc", "proto_conv"]);
    }
    mods.sort_unstable();
    for m in mods {
        let _ = writeln!(s, "pub mod {m};");
    }
    s.push_str("\n#[cfg(test)]\nmod tests;\n");
    s
}

// --- Tipos -----------------------------------------------------------------

fn types(ir: &Ir) -> String {
    // En una api, los tipos van y vienen en JSON.
    let api = is_api(ir);
    let mut s = header();
    s.push_str("//! Tipos del dominio, de `rules/vocabulary.json`.\n");
    s.push_str("#![allow(unused_imports, clippy::all)]\n\nuse chrono::{DateTime, NaiveDate, TimeDelta, Utc};\nuse rust_decimal::Decimal;\n\nuse super::store::Keyed;\n");
    for e in &ir.enums {
        let _ = writeln!(
            s,
            "\n#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]"
        );
        if api {
            s.push_str("#[derive(serde::Serialize, serde::Deserialize)]\n");
        }
        let _ = writeln!(s, "pub enum {} {{", e.name);
        for (i, v) in e.values.iter().enumerate() {
            if i == 0 {
                s.push_str("    #[default]\n");
            }
            if api {
                let _ = writeln!(s, "    #[serde(rename = {})]", quoted(v));
            }
            let _ = writeln!(s, "    {},", variant(v));
        }
        s.push_str("}\n");
        let _ = writeln!(s, "\nimpl {} {{", e.name);
        s.push_str("    /// Valor tal como está en las reglas.\n    pub fn as_str(&self) -> &'static str {\n        match self {\n");
        for v in &e.values {
            let _ = writeln!(s, "            Self::{} => {},", variant(v), quoted(v));
        }
        s.push_str(
            "        }\n    }\n\n    pub fn parse(s: &str) -> Option<Self> {\n        match s {\n",
        );
        for v in &e.values {
            let _ = writeln!(
                s,
                "            {} => Some(Self::{}),",
                quoted(v),
                variant(v)
            );
        }
        s.push_str("            _ => None,\n        }\n    }\n}\n");
    }
    let extra = flow_types(ir);
    for t in ir.types.iter().chain(extra.iter()) {
        let entity = ir.type_def(&t.term).is_some();
        s.push('\n');
        s.push_str(&doc("", &t.doc));
        s.push_str("#[derive(Debug, Clone, PartialEq, Default)]\n");
        if api {
            s.push_str("#[derive(serde::Serialize, serde::Deserialize)]\n#[serde(default)]\n");
        }
        let _ = writeln!(s, "pub struct {} {{", t.name);
        for f in &t.fields {
            s.push_str(&doc("    ", &f.doc));
            let _ = writeln!(s, "    pub {}: {},", ident(&f.name), field_type(f));
        }
        if entity {
            s.push_str("    /// Clave con la que está guardada (la pone el almacén al leerla).\n");
            if api {
                s.push_str("    #[serde(skip)]\n");
            }
            s.push_str("    pub stored_key: Option<String>,\n");
        }
        s.push_str("}\n");
        if entity {
            let _ = writeln!(
                s,
                "\nimpl Keyed for {n} {{\n    fn stored_key(&self) -> Option<&str> {{\n        self.stored_key.as_deref()\n    }}\n\n    fn set_stored_key(&mut self, key: String) {{\n        self.stored_key = Some(key);\n    }}\n}}",
                n = t.name
            );
        }
    }
    s
}

// --- Reglas ----------------------------------------------------------------

fn kind_name(k: RuleKind) -> &'static str {
    match k {
        RuleKind::Definition => "definición",
        RuleKind::Derivation => "derivación",
        RuleKind::Obligation => "obligación",
        RuleKind::Prohibition => "prohibición",
        RuleKind::Permission => "permiso",
    }
}

fn params(ir: &Ir, roots: &[String]) -> String {
    roots
        .iter()
        .map(|r| {
            let ty = ir
                .type_def(r)
                .map(|t| t.name.clone())
                .unwrap_or_else(|| pascal(r));
            format!("{}: &{ty}", ident(r))
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn rules(ir: &Ir) -> String {
    let mut s = header();
    s.push_str("//! Reglas de negocio, de `rules/rules.json`: una función por regla.\n//! Devuelven `true` si la regla se cumple (null no se cumple).\n");
    s.push_str(PRELUDE);
    for r in &ir.rules {
        s.push('\n');
        let text = format!("{} · {}: {}", r.id, kind_name(r.kind), r.statement);
        if matches!(r.body, RuleBody::None) {
            // Sin condición no hay función: queda su enunciado.
            s.push_str(&doc("", &text));
            let _ = writeln!(
                s,
                "pub const {}: &str = {};",
                r.fn_name.to_ascii_uppercase(),
                quoted(&r.statement)
            );
            continue;
        }
        s.push_str(&doc("", &text));
        let p = params(ir, &r.params);
        match &r.body {
            RuleBody::Condition(c) => {
                let check = match r.kind {
                    RuleKind::Prohibition => "!feel::is_true(condition)",
                    _ => "feel::is_true(condition)",
                };
                let _ = writeln!(
                    s,
                    "pub fn {}({p}) -> bool {{\n    let condition: Option<bool> = {};\n    {check}\n}}",
                    r.fn_name,
                    compile(c)
                );
            }
            RuleBody::Derivation {
                target,
                value,
                guard,
            } => {
                let ty = rust_type(&target.ty);
                let ret = if target.ty.is_list() {
                    ty.clone()
                } else {
                    format!("Option<{ty}>")
                };
                let _ = writeln!(s, "/// Calcula el valor del atributo que deriva.");
                let _ = writeln!(s, "pub fn {}({p}) -> {ret} {{", r.fn_name);
                if let Some(g) = guard {
                    let empty = if target.ty.is_list() {
                        "Vec::new()"
                    } else {
                        "None"
                    };
                    let _ = writeln!(
                        s,
                        "    if !feel::is_true({}) {{\n        return {empty};\n    }}",
                        compile(g)
                    );
                }
                let _ = writeln!(s, "    {}\n}}", compile_as(value, &target.ty));
            }
            RuleBody::None => unreachable!(),
        }
    }
    s
}

// --- Decisiones ------------------------------------------------------------

fn decisions(ir: &Ir) -> String {
    let mut s = header();
    s.push_str("//! Tablas de decisión, de `rules/decisions.json`: una función por tabla.\n");
    s.push_str(PRELUDE);
    for d in &ir.decisions {
        let policy = match d.hit_policy {
            HitPolicy::Unique => "unique",
            HitPolicy::First => "first",
            HitPolicy::Any => "any",
            HitPolicy::Collect => "collect",
        };
        let _ = write!(
            s,
            "\n/// Salida de {} ({}).\n#[derive(Debug, Clone, PartialEq)]\npub struct {} {{\n",
            d.id, d.name, d.output_type
        );
        for o in &d.outputs {
            s.push_str(&doc("    ", &o.doc));
            let _ = writeln!(
                s,
                "    pub {}: Option<{}>,",
                ident(&o.name),
                rust_type(&o.ty)
            );
        }
        s.push_str("}\n\n");
        s.push_str(&doc(
            "",
            &format!("{} · {} (política {policy}).", d.id, d.name),
        ));
        // Las filas con descripción, en la documentación (el formateador
        // quita los comentarios del cuerpo).
        let described: Vec<String> = d
            .rows
            .iter()
            .enumerate()
            .filter_map(|(i, row)| {
                row.description.as_ref().map(|t| {
                    format!(
                        "- Fila {}: {}",
                        i + 1,
                        t.split_whitespace().collect::<Vec<_>>().join(" ")
                    )
                })
            })
            .collect();
        if !described.is_empty() {
            s.push_str("///\n");
            for line in described {
                s.push_str(&doc("", &line));
            }
        }
        let ret = if d.hit_policy == HitPolicy::Collect {
            format!("Vec<{}>", d.output_type)
        } else {
            format!("Option<{}>", d.output_type)
        };
        let _ = writeln!(
            s,
            "pub fn {}({}) -> {ret} {{",
            d.fn_name,
            params(ir, &d.params)
        );
        // Entradas: los números se comparan como decimales.
        let mut input_types = Vec::new();
        for (name, x) in &d.inputs {
            let t = if x.ty.is_numeric() {
                IrType::Decimal
            } else {
                x.ty.clone()
            };
            let _ = writeln!(
                s,
                "    let in_{} = {};",
                name,
                coerce(&compile(x), &x.ty, &t)
            );
            input_types.push(t);
        }
        if d.hit_policy == HitPolicy::Collect {
            s.push_str("    let mut out = Vec::new();\n");
        }
        for row in &d.rows {
            let conds: Vec<String> = row
                .cells
                .iter()
                .zip(&d.inputs)
                .zip(&input_types)
                .map(|((cell, (name, _)), t)| {
                    cell_code(cell, &format!("in_{name}"), t, row.cells.len() == 1)
                })
                .collect();
            let fields: Vec<String> = row
                .outputs
                .iter()
                .zip(&d.outputs)
                .map(|(x, o)| format!("{}: {}", ident(&o.name), compile_as(x, &o.ty)))
                .collect();
            let value = format!("{} {{ {} }}", d.output_type, fields.join(", "));
            let cond = if conds.is_empty() {
                "true".to_owned()
            } else {
                conds.join(" && ")
            };
            if d.hit_policy == HitPolicy::Collect {
                let _ = writeln!(s, "    if {cond} {{\n        out.push({value});\n    }}");
            } else {
                let _ = writeln!(s, "    if {cond} {{\n        return Some({value});\n    }}");
            }
        }
        s.push_str(if d.hit_policy == HitPolicy::Collect {
            "    out\n}\n"
        } else {
            "    None\n}\n"
        });
    }
    s
}

/// La condición de una celda. `alone`: es la única de su fila (no se une a
/// otras con `&&`).
fn cell_code(cell: &TCell, var: &str, ty: &IrType, alone: bool) -> String {
    match cell {
        TCell::Any => "true".into(),
        TCell::Tests { negated, tests } => {
            let parts: Vec<String> = tests
                .iter()
                .map(|t| match t {
                    TTest::Eq(e) => format!(
                        "feel::is_true(feel::cmp({var}.clone(), {}, feel::Cmp::Eq))",
                        compile_as(e, ty)
                    ),
                    TTest::Cmp(op, e) => {
                        let op = match op {
                            CmpOp::Eq => "Eq",
                            CmpOp::Ne => "Ne",
                            CmpOp::Lt => "Lt",
                            CmpOp::Le => "Le",
                            CmpOp::Gt => "Gt",
                            CmpOp::Ge => "Ge",
                        };
                        format!(
                            "feel::is_true(feel::cmp({var}.clone(), {}, feel::Cmp::{op}))",
                            compile_as(e, ty)
                        )
                    }
                    TTest::Range(r) => format!(
                        "feel::is_true(feel::in_range({var}.clone(), {}, {}, {}, {}))",
                        compile_as(&r.low, ty),
                        r.low_inclusive,
                        compile_as(&r.high, ty),
                        r.high_inclusive
                    ),
                })
                .collect();
            // Entre paréntesis solo si hace falta: `if (a) {` da un aviso de
            // rustc por cada fila, y entre todos tapan los errores.
            let any = if parts.len() > 1 && (*negated || !alone) {
                format!("({})", parts.join(" || "))
            } else {
                parts.join(" || ")
            };
            if *negated { format!("!{any}") } else { any }
        }
    }
}

// --- Errores ---------------------------------------------------------------

fn errors(ir: &Ir) -> String {
    let mut s = header();
    s.push_str(
        "//! Errores de las operaciones: los de negocio (`BusinessError`, de las\n\
         //! reglas) y el de una operación (`OpError`), que el servidor gRPC o HTTP\n\
         //! traduce a su protocolo.\n#![allow(clippy::all)]\n\n\
         #[derive(Debug, Clone, Copy, PartialEq, Eq)]\npub enum BusinessError {\n",
    );
    for e in &ir.errors {
        s.push_str(&doc("    ", &e.description));
        let _ = writeln!(s, "    {},", e.name);
    }
    s.push_str("}\n\nimpl BusinessError {\n    /// Motivo (`ORDER_BELOW_MINIMUM`).\n    pub fn reason(&self) -> &'static str {\n        match *self {\n");
    for e in &ir.errors {
        let _ = writeln!(s, "            Self::{} => {},", e.name, quoted(&e.id));
    }
    s.push_str("        }\n    }\n\n    pub fn description(&self) -> &'static str {\n        match *self {\n");
    for e in &ir.errors {
        let _ = writeln!(
            s,
            "            Self::{} => {},",
            e.name,
            quoted(&e.description)
        );
    }
    s.push_str(
        "        }\n    }\n}\n\n\
         impl std::fmt::Display for BusinessError {\n    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {\n        write!(f, \"{}: {}\", self.reason(), self.description())\n    }\n}\n\n\
         impl std::error::Error for BusinessError {}\n\n\
         /// Cómo termina mal una operación.\n\
         #[derive(Debug, Clone, PartialEq)]\npub enum OpError {\n\
         \x20   /// Una regla de negocio no se cumple.\n    Business(BusinessError),\n\
         \x20   /// La entrada no es válida (un valor que no se puede leer, una clave que falta).\n    Invalid(String),\n\
         \x20   /// La operación aún no está escrita.\n    NotImplemented(String),\n\
         \x20   /// Un fallo que no es de negocio (el almacén no responde...).\n    Internal(String),\n}\n\n\
         impl std::fmt::Display for OpError {\n    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {\n        match self {\n\
         \x20           OpError::Business(e) => write!(f, \"{e}\"),\n\
         \x20           OpError::Invalid(m) | OpError::NotImplemented(m) | OpError::Internal(m) => f.write_str(m),\n        }\n    }\n}\n\n\
         impl std::error::Error for OpError {}\n\n\
         impl From<BusinessError> for OpError {\n    fn from(e: BusinessError) -> Self {\n        OpError::Business(e)\n    }\n}\n\n\
         impl From<super::store::StoreError> for OpError {\n    fn from(e: super::store::StoreError) -> Self {\n        OpError::Internal(format!(\"almacén: {e}\"))\n    }\n}\n",
    );
    s
}

/// `src/generated/grpc.rs` (service): de gRPC a las operaciones y de sus
/// errores a `tonic::Status`.
fn grpc(ir: &Ir) -> String {
    let mut s = header();
    s.push_str(
        "//! El servicio gRPC sobre las operaciones: convierte los mensajes del\n\
         //! .proto en los tipos del dominio y los errores en `tonic::Status`.\n\
         #![allow(unused_imports, clippy::all)]\n\n\
         use tonic::Status;\n\n\
         use super::errors::{BusinessError, OpError};\nuse super::flows;\nuse super::store::StoreError;\nuse super::types::*;\n\
         use crate::pb;\nuse crate::state::AppState;\n\n\
         /// Metadato de la respuesta con el motivo de un error de negocio: quien\n\
         /// llama lo lee de aquí, sin tener que interpretar el mensaje.\n\
         pub const REASON_HEADER: &str = \"x-error-reason\";\n\n\
         /// Un error de negocio es `FAILED_PRECONDITION`, con el motivo delante\n\
         /// en el mensaje y en el metadato `x-error-reason`.\n\
         impl From<BusinessError> for Status {\n    fn from(e: BusinessError) -> Self {\n\
         \x20       let mut md = tonic::metadata::MetadataMap::new();\n\
         \x20       md.insert(REASON_HEADER, tonic::metadata::MetadataValue::from_static(e.reason()));\n\
         \x20       Status::with_metadata(tonic::Code::FailedPrecondition, e.to_string(), md)\n    }\n}\n\n\
         impl From<OpError> for Status {\n    fn from(e: OpError) -> Self {\n        match e {\n\
         \x20           OpError::Business(b) => b.into(),\n\
         \x20           OpError::Invalid(m) => Status::invalid_argument(m),\n\
         \x20           OpError::NotImplemented(m) => Status::unimplemented(m),\n\
         \x20           OpError::Internal(m) => Status::internal(m),\n        }\n    }\n}\n\n\
         /// Un fallo del almacén es un error interno.\n\
         impl From<StoreError> for Status {\n    fn from(e: StoreError) -> Self {\n        Status::internal(format!(\"almacén: {e}\"))\n    }\n}\n\n\
         /// Un paso `call` escrito con `tonic::Status` también vale.\n\
         impl From<Status> for OpError {\n    fn from(s: Status) -> Self {\n        match s.code() {\n\
         \x20           tonic::Code::InvalidArgument => OpError::Invalid(s.message().to_owned()),\n\
         \x20           tonic::Code::Unimplemented => OpError::NotImplemented(s.message().to_owned()),\n\
         \x20           _ => OpError::Internal(s.message().to_owned()),\n        }\n    }\n}\n\n\
         impl BusinessError {\n    /// El motivo como valor del enum `ErrorReason` del .proto.\n    pub fn proto(&self) -> pb::ErrorReason {\n        match *self {\n",
    );
    for e in &ir.errors {
        let _ = writeln!(
            s,
            "            Self::{n} => pb::ErrorReason::{n},",
            n = e.name
        );
    }
    s.push_str("        }\n    }\n}\n");
    let _ = write!(
        s,
        "\n/// Módulo en los logs.\nconst MODULE: &str = {module:?};\n\n\
         /// El motivo de un error (`ORDER_NOT_FOUND: ...` → `ORDER_NOT_FOUND`).\n\
         fn reason_of(s: &Status) -> &str {{\n\
         \x20   if let Some(r) = s.metadata().get(REASON_HEADER).and_then(|v| v.to_str().ok()) {{\n        return r;\n    }}\n\
         \x20   match s.code() {{\n\
         \x20       tonic::Code::FailedPrecondition | tonic::Code::NotFound => s.message().split(':').next().unwrap_or(\"\"),\n\
         \x20       _ => \"\",\n    }}\n}}\n\n\
         /// Una llamada gRPC con su trackingId (el de los metadatos o uno nuevo):\n\
         /// todas las líneas de log de la llamada lo llevan, se registra cómo acabó\n\
         /// y vuelve en los metadatos de la respuesta.\n\
         pub async fn traced<T, R, F>(\n    operation: &'static str,\n    request: tonic::Request<T>,\n    handler: impl FnOnce(T) -> F,\n) -> Result<tonic::Response<R>, Status>\n\
         where\n    F: std::future::Future<Output = Result<R, Status>>,\n{{\n\
         \x20   use tracing::Instrument;\n\
         \x20   use super::tracking;\n\
         \x20   let id = tracking::accept(request.metadata().get(tracking::HEADER).and_then(|v| v.to_str().ok()));\n\
         \x20   let span = tracing::info_span!(\"rpc\", tracking_id = %id, module = MODULE, operation);\n\
         \x20   let start = std::time::Instant::now();\n\
         \x20   let result = tracking::scope(id.clone(), handler(request.into_inner()).instrument(span.clone())).await;\n\
         \x20   let ms = start.elapsed().as_millis() as u64;\n\
         \x20   let value: tonic::metadata::MetadataValue<_> = id.parse().unwrap_or_else(|_| tonic::metadata::MetadataValue::from_static(\"\"));\n\
         \x20   let _enter = span.enter();\n\
         \x20   match result {{\n\
         \x20       Ok(r) => {{\n\
         \x20           tracing::info!(ms, code = \"OK\", \"rpc\");\n\
         \x20           let mut r = tonic::Response::new(r);\n\
         \x20           r.metadata_mut().insert(tracking::HEADER, value);\n\
         \x20           Ok(r)\n        }}\n\
         \x20       Err(mut e) => {{\n\
         \x20           let code = format!(\"{{:?}}\", e.code());\n\
         \x20           match e.code() {{\n\
         \x20               tonic::Code::Internal | tonic::Code::Unknown | tonic::Code::Unimplemented | tonic::Code::Unavailable => {{\n\
         \x20                   tracing::error!(ms, code, detail = e.message(), \"rpc\")\n                }}\n\
         \x20               _ => tracing::warn!(ms, code, reason = reason_of(&e), detail = e.message(), \"rpc\"),\n            }}\n\
         \x20           e.metadata_mut().insert(tracking::HEADER, value);\n\
         \x20           Err(e)\n        }}\n    }}\n}}\n",
        module = ir.module
    );
    for op in rpcs(ir) {
        let Some(flow) = &op.flow else { continue };
        let _ = write!(
            s,
            "\n/// {id} por gRPC.\npub async fn {f}(state: &AppState, request: pb::{id}Request) -> Result<pb::{id}Response, Status> {{\n\
             \x20   let input = {req}::try_from(request)?;\n\
             \x20   let out = flows::{f}(state, input).await?;\n\
             \x20   Ok(pb::{id}Response::from(&out))\n}}\n",
            id = op.id,
            f = op.fn_name,
            req = flow.request.name
        );
    }
    s
}

// --- Conversiones con el .proto ---------------------------------------------

/// Términos que están en el .proto: los que alcanzan los campos de las
/// operaciones internas (igual que `myfactory_rules::proto`).
fn proto_terms(ir: &Ir) -> Vec<&TypeDef> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    let mut queue: VecDeque<String> = ir
        .operations
        .iter()
        .filter(|o| o.exposure == Exposure::Internal)
        .flat_map(|o| o.input.iter().chain(&o.output))
        .filter_map(|f| ref_of(&f.ty))
        .collect();
    while let Some(t) = queue.pop_front() {
        if !seen.insert(t.clone()) {
            continue;
        }
        if let Some(td) = ir.type_def(&t) {
            queue.extend(
                td.fields
                    .iter()
                    .filter(|f| !f.secret)
                    .filter_map(|f| ref_of(&f.ty)),
            );
            out.push(td);
        }
    }
    out
}

fn ref_of(ty: &IrType) -> Option<String> {
    match ty {
        IrType::Ref(t) => Some(t.clone()),
        IrType::List(inner) => ref_of(inner),
        _ => None,
    }
}

/// Enum anidado de prost: `pb::order::Status`.
fn pb_enum(term: &str, attr: &str) -> String {
    format!("pb::{}::{}", term, pascal(attr))
}

fn proto_conv(ir: &Ir) -> String {
    let mut s = header();
    s.push_str(
        "//! Conversiones entre los mensajes del .proto (`crate::pb`) y los tipos\n\
         //! del dominio. Decimales y fechas viajan como texto; las fechas y horas,\n\
         //! como `Timestamp`.\n\
         #![allow(unused_imports, unused_variables, clippy::all)]\n\n\
         use chrono::{DateTime, NaiveDate, Utc};\nuse rust_decimal::Decimal;\nuse tonic::Status;\n\n\
         use super::feel;\nuse super::types::*;\nuse crate::pb;\n\n\
         fn bad(field: &str, value: &str) -> Status {\n    Status::invalid_argument(format!(\"{field}: valor no válido: {value}\"))\n}\n\n\
         fn ts(v: &DateTime<Utc>) -> prost_types::Timestamp {\n    prost_types::Timestamp { seconds: v.timestamp(), nanos: v.timestamp_subsec_nanos() as i32 }\n}\n\n\
         fn from_ts(field: &str, v: &prost_types::Timestamp) -> Result<DateTime<Utc>, Status> {\n    DateTime::from_timestamp(v.seconds, v.nanos.max(0) as u32).ok_or_else(|| bad(field, &format!(\"{v:?}\")))\n}\n",
    );
    let extra = flow_types(ir);
    for t in proto_terms(ir).into_iter().chain(extra.iter()) {
        // Enums de los atributos: de un lado a otro.
        for f in t.fields.iter().filter(|f| !f.secret) {
            let IrType::Enum(name) = scalar_of(&f.ty) else {
                continue;
            };
            let Some(e) = ir.enum_def(name) else { continue };
            let pe = pb_enum(&t.term, &f.name);
            let _ = write!(
                s,
                "\nfn {term}_{attr}_to_pb(v: {name}) -> i32 {{\n    match v {{\n",
                term = t.term,
                attr = f.name
            );
            for v in &e.values {
                let _ = writeln!(
                    s,
                    "        {name}::{v} => {pe}::{v} as i32,",
                    v = variant(v)
                );
            }
            s.push_str("    }\n}\n");
            let _ = write!(
                s,
                "\nfn {term}_{attr}_from_pb(v: i32) -> Option<{name}> {{\n    match {pe}::try_from(v).ok()? {{\n",
                term = t.term,
                attr = f.name
            );
            for v in &e.values {
                let _ = writeln!(s, "        {pe}::{v} => Some({name}::{v}),", v = variant(v));
            }
            let _ = write!(s, "        {pe}::Unspecified => None,\n    }}\n}}\n");
        }
        // Dominio → .proto.
        let _ = write!(
            s,
            "\nimpl From<&{n}> for pb::{n} {{\n    fn from(v: &{n}) -> Self {{\n        Self {{\n",
            n = t.name
        );
        // Los secretos no están en el mensaje.
        for f in t.fields.iter().filter(|f| !f.secret) {
            let _ = writeln!(s, "            {}: {},", ident(&f.name), to_pb(t, f));
        }
        s.push_str("        }\n    }\n}\n");
        // .proto → dominio.
        let _ = write!(
            s,
            "\nimpl TryFrom<pb::{n}> for {n} {{\n    type Error = Status;\n\n    fn try_from(v: pb::{n}) -> Result<Self, Status> {{\n        Ok(Self {{\n",
            n = t.name
        );
        for f in &t.fields {
            let value = if f.secret {
                "Default::default()".to_owned()
            } else {
                from_pb(t, f)
            };
            let _ = writeln!(s, "            {}: {value},", ident(&f.name));
        }
        if ir.type_def(&t.term).is_some() {
            s.push_str("            stored_key: None,\n");
        }
        s.push_str("        })\n    }\n}\n");
    }
    s
}

fn scalar_of(ty: &IrType) -> &IrType {
    match ty {
        IrType::List(inner) => inner,
        t => t,
    }
}

/// Campo del dominio → campo de prost.
fn to_pb(t: &TypeDef, f: &FieldDef) -> String {
    let v = format!("v.{}", ident(&f.name));
    let one = |x: &str, ty: &IrType| -> String {
        match ty {
            IrType::Decimal | IrType::Date => format!("{x}.to_string()"),
            IrType::DateTime => format!("ts(&{x})"),
            IrType::Enum(_) => format!("{}_{}_to_pb({x})", t.term, f.name),
            IrType::Ref(r) => format!("pb::{}::from({x}.as_ref())", pascal(r)),
            IrType::String => format!("{x}.clone()"),
            _ => x.to_owned(),
        }
    };
    match &f.ty {
        IrType::List(inner) => {
            // `x` es una referencia a cada elemento.
            let body = match &**inner {
                IrType::Ref(r) => format!("pb::{}::from(x)", pascal(r)),
                IrType::Decimal | IrType::Date => "x.to_string()".to_owned(),
                IrType::DateTime => "ts(x)".to_owned(),
                IrType::Enum(_) => format!("{}_{}_to_pb(*x)", t.term, f.name),
                IrType::String => "x.clone()".to_owned(),
                _ => "*x".to_owned(),
            };
            format!("{v}.iter().map(|x| {body}).collect()")
        }
        IrType::Ref(r) => format!("{v}.as_deref().map(|x| pb::{}::from(x).into())", pascal(r)),
        IrType::DateTime => {
            if f.optional {
                format!("{v}.as_ref().map(ts)")
            } else {
                format!("Some(ts(&{v}))")
            }
        }
        ty if f.optional => format!(
            "{v}.clone().map(|x| {})",
            one("x", ty).replace("x.clone()", "x")
        ),
        ty => one(&v, ty),
    }
}

/// Campo de prost → campo del dominio (con errores de valores no válidos).
fn from_pb(t: &TypeDef, f: &FieldDef) -> String {
    let name = &f.name;
    let v = format!("v.{}", ident(name));
    let parse = |x: &str, ty: &IrType| -> String {
        match ty {
            IrType::Decimal => format!(
                "feel::dec(&{x}).ok_or_else(|| bad({}, &{x}))?",
                quoted(name)
            ),
            IrType::Date => format!(
                "feel::date(&{x}).ok_or_else(|| bad({}, &{x}))?",
                quoted(name)
            ),
            IrType::DateTime => format!("from_ts({}, &{x})?", quoted(name)),
            IrType::Enum(_) => format!(
                "{}_{}_from_pb({x}).ok_or_else(|| bad({}, &{x}.to_string()))?",
                t.term,
                name,
                quoted(name)
            ),
            IrType::Ref(r) => format!("{}::try_from({x})?", pascal(r)),
            _ => x.to_owned(),
        }
    };
    match &f.ty {
        IrType::List(inner) => format!(
            "{v}.into_iter().map(|x| Ok({})).collect::<Result<Vec<_>, Status>>()?",
            parse("x", inner)
        ),
        // Un mensaje anidado puede venir en Box (si es recursivo): Box::from vale para los dos.
        IrType::Ref(r) => format!(
            "{v}.map(|x| -> Result<Box<{n}>, Status> {{ Ok(Box::new({n}::try_from(*Box::<pb::{n}>::from(x))?)) }}).transpose()?",
            n = pascal(r)
        ),
        IrType::DateTime => {
            if f.optional {
                format!(
                    "{v}.as_ref().map(|x| from_ts({}, x)).transpose()?",
                    quoted(name)
                )
            } else {
                format!(
                    "from_ts({q}, &{v}.ok_or_else(|| bad({q}, \"falta\"))?)?",
                    q = quoted(name)
                )
            }
        }
        ty if f.optional => match ty {
            IrType::String | IrType::Integer | IrType::Boolean => v,
            _ => format!(
                "{v}.map(|x| -> Result<_, Status> {{ Ok({}) }}).transpose()?",
                parse("x", ty)
            ),
        },
        ty => parse(&v, ty),
    }
}

// --- Tests -----------------------------------------------------------------

/// Valor de un literal para un campo del tipo `ty` (sin `Option`).
fn lit_value(l: &Lit, ty: &IrType) -> String {
    match (l, ty) {
        (Lit::Number(n), IrType::Integer) => n.clone(),
        (Lit::Number(n), _) => format!("feel::dec({}).unwrap()", quoted(n)),
        (Lit::String(s), IrType::Enum(e)) => format!("{e}::{}", variant(s)),
        (Lit::String(s), _) => format!("String::from({})", quoted(s)),
        (Lit::Bool(b), _) => b.to_string(),
        (Lit::Temporal(t), IrType::DateTime) => format!("feel::datetime({}).unwrap()", quoted(t)),
        (Lit::Temporal(t), _) => format!("feel::date({}).unwrap()", quoted(t)),
        (Lit::Null, _) => "Default::default()".into(),
    }
}

/// Sentencias que dan el valor `l` a la ruta `path` (`order.customer.tier`).
fn setter(ir: &Ir, path: &str, l: &Lit) -> Option<String> {
    let parts: Vec<&str> = path.split('.').collect();
    let mut term = ir.type_def(parts[0])?;
    let mut target = ident(parts[0]);
    let mut lines = String::new();
    for (i, seg) in parts.iter().enumerate().skip(1) {
        let f = term.field(seg)?;
        let last = i == parts.len() - 1;
        match (&f.ty, last) {
            (IrType::Ref(r), false) => {
                target = format!(
                    "{target}.{}.get_or_insert_with(Default::default)",
                    ident(seg)
                );
                term = ir.type_def(r)?;
            }
            (IrType::List(inner), false) => {
                let IrType::Ref(r) = &**inner else {
                    return None;
                };
                let _ = writeln!(
                    lines,
                    "    {target}.{}.push(Default::default());",
                    ident(seg)
                );
                target = format!("{target}.{}.last_mut().unwrap()", ident(seg));
                term = ir.type_def(r)?;
            }
            (IrType::List(inner), true) => {
                let _ = writeln!(
                    lines,
                    "    {target}.{}.push({});",
                    ident(seg),
                    lit_value(l, inner)
                );
            }
            (ty, true) => {
                let value = lit_value(l, ty);
                let value = if f.optional {
                    format!("Some({value})")
                } else {
                    value
                };
                let _ = writeln!(lines, "    {target}.{} = {value};", ident(seg));
            }
            _ => return None,
        }
    }
    Some(lines)
}

fn tests(ir: &Ir) -> String {
    let mut s = header();
    s.push_str(
        "//! Tests que salen de las reglas: una fila de cada tabla de decisión y\n//! los valores frontera de las reglas que comparan.\n",
    );
    s.push_str(PRELUDE);
    s.push_str("use super::decisions::*;\nuse super::rules::*;\n");
    for c in &ir.cases {
        let (roots, call) = if let Some(r) = ir.rules.iter().find(|r| r.id == c.subject) {
            (
                &r.params,
                format!(
                    "{}({})",
                    r.fn_name,
                    r.params
                        .iter()
                        .map(|p| format!("&{}", ident(p)))
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            )
        } else if let Some(d) = ir.decisions.iter().find(|d| d.id == c.subject) {
            (
                &d.params,
                format!(
                    "{}({})",
                    d.fn_name,
                    d.params
                        .iter()
                        .map(|p| format!("&{}", ident(p)))
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
            )
        } else {
            continue;
        };
        let mut body = String::new();
        for r in roots {
            let Some(t) = ir.type_def(r) else { continue };
            let _ = writeln!(body, "    let mut {} = {}::default();", ident(r), t.name);
        }
        let mut ok = true;
        for (path, l) in &c.inputs {
            match setter(ir, path, l) {
                Some(lines) => body.push_str(&lines),
                None => ok = false,
            }
        }
        if !ok {
            continue;
        }
        match &c.expected {
            Expected::Holds(true) => {
                let _ = writeln!(body, "    assert!({call});");
            }
            Expected::Holds(false) => {
                let _ = writeln!(body, "    assert!(!{call});");
            }
            Expected::Row(None) => {
                let _ = writeln!(body, "    assert_eq!({call}, None);");
            }
            Expected::Row(Some(outs)) => {
                let Some(d) = ir.decisions.iter().find(|d| d.id == c.subject) else {
                    continue;
                };
                let fields: Vec<String> = d
                    .outputs
                    .iter()
                    .zip(outs)
                    .map(|(o, l)| {
                        let v = match l {
                            Lit::Null => "None".to_owned(),
                            Lit::Number(n) if o.ty == IrType::Decimal => {
                                format!("feel::dec({})", quoted(n))
                            }
                            l => format!("Some({})", lit_value(l, &o.ty)),
                        };
                        format!("{}: {v}", ident(&o.name))
                    })
                    .collect();
                let _ = writeln!(
                    body,
                    "    assert_eq!({call}, Some({} {{ {} }}));",
                    d.output_type,
                    fields.join(", ")
                );
            }
        }
        let _ = write!(s, "\n#[test]\nfn {}() {{\n{body}}}\n", c.name);
    }
    s
}

// --- Esqueleto ---------------------------------------------------------------

fn cargo_toml(ir: &Ir) -> String {
    format!(
        "# {MARK}. Si lo editas, borra esta línea para que no se vuelva a generar.\n\
         [package]\nname = {name}\nversion = \"0.1.0\"\nedition = \"2024\"\npublish = false\n\n\
         [dependencies]\n\
         chrono = {{ version = \"0.4\", default-features = false, features = [\"clock\", \"std\"] }}\n\
         prost = \"0.14\"\nprost-types = \"0.14\"\nrust_decimal = \"1\"\n\
         sqlx = {{ version = \"0.9\", default-features = false, features = [\"runtime-tokio\", \"postgres\", \"rust_decimal\", \"chrono\"] }}\n\
         tokio = {{ version = \"1\", features = [\"macros\", \"rt-multi-thread\", \"net\", \"sync\", \"time\"] }}\n\
         tonic = \"0.14\"\ntonic-prost = \"0.14\"\n\
         tracing = \"0.1\"\n\
         tracing-subscriber = {{ version = \"0.3\", features = [\"json\", \"env-filter\"] }}\n\
         uuid = {{ version = \"1\", features = [\"v7\"] }}\n\n\
         [build-dependencies]\nprotoc-bin-vendored = \"3\"\ntonic-prost-build = \"0.14\"\n",
        name = quoted(&ir.module)
    )
}

fn build_rs(ir: &Ir) -> String {
    format!(
        "{}// Compila el contrato gRPC con el protoc incluido (en el contenedor de build no hay protoc).\n\
         fn main() -> Result<(), Box<dyn std::error::Error>> {{\n\
         \x20   // SAFETY: build.rs es de un solo hilo.\n\
         \x20   unsafe {{ std::env::set_var(\"PROTOC\", protoc_bin_vendored::protoc_bin_path()?) }};\n\
         \x20   let include = protoc_bin_vendored::include_path()?;\n\
         \x20   tonic_prost_build::configure().compile_protos(\n        &[std::path::PathBuf::from(\"proto/{proto}.proto\")],\n        &[std::path::PathBuf::from(\"proto\"), include],\n    )?;\n\
         \x20   println!(\"cargo:rerun-if-changed=proto\");\n    Ok(())\n}}\n",
        scaffold_header(),
        proto = crate_name(&ir.module)
    )
}

fn main_rs(ir: &Ir) -> String {
    format!(
        "{}//! Servidor gRPC de {module}. Escucha en `PORT` (por defecto 50051).\n\n\
         #[tokio::main]\nasync fn main() -> Result<(), Box<dyn std::error::Error>> {{\n\
         \x20   // Logs en JSON con el trackingId de cada petición.\n\
         \x20   {krate}::generated::tracking::init_logs(\"{module}\");\n\
         \x20   let port: u16 = std::env::var(\"PORT\").ok().and_then(|p| p.parse().ok()).unwrap_or(50051);\n\
         \x20   let addr = std::net::SocketAddr::from(([0, 0, 0, 0], port));\n\
         \x20   // Con DATABASE_URL, en Postgres (crea o pone al día sus tablas); sin ella, en memoria.\n\
         \x20   let state = std::sync::Arc::new({krate}::state::AppState::from_env().await?);\n\
         \x20   tracing::info!(%addr, store = state.store_name(), \"{module} escuchando\");\n\
         \x20   tonic::transport::Server::builder()\n        .add_service({krate}::server::service(state))\n        .serve(addr)\n        .await?;\n    Ok(())\n}}\n",
        scaffold_header(),
        module = ir.module,
        krate = crate_name(&ir.module)
    )
}

fn lib_rs(ir: &Ir) -> String {
    format!(
        "{}//! {module}: servicio gRPC escrito desde sus reglas (`rules/`).\n//! `generated` sale de las reglas sin LLM; `ops` son las operaciones.\n\n\
         pub mod generated;\npub mod ops;\npub mod server;\npub mod state;\n\n\
         /// Código generado desde `proto/{proto}.proto`.\npub mod pb {{\n    tonic::include_proto!({pkg});\n}}\n",
        scaffold_header(),
        module = ir.module,
        proto = crate_name(&ir.module),
        pkg = quoted(&ir.proto_package)
    )
}

fn state_rs(ir: &Ir) -> String {
    let mut s = scaffold_header();
    s.push_str(
        "//! Estado del servicio: un repositorio por término, en Postgres (con\n\
         //! `DATABASE_URL`) o en memoria (por defecto: tests y desarrollo).\n\n\
         use crate::generated::store::{self, Store, StoreError};\nuse crate::generated::types::*;\n\n\
         #[derive(Default)]\npub struct AppState {\n",
    );
    for t in &ir.types {
        let _ = writeln!(s, "    pub {}: Store<{}>,", ident(&t.term), t.name);
    }
    s.push_str(
        "}\n\nimpl AppState {\n\
         \x20   /// Con `DATABASE_URL`, en Postgres: conecta y crea o pone al día sus tablas.\n\
         \x20   /// Sin ella, en memoria.\n\
         \x20   pub async fn from_env() -> Result<Self, StoreError> {\n\
         \x20       match std::env::var(\"DATABASE_URL\") {\n\
         \x20           Ok(url) if !url.is_empty() => Self::postgres(&url).await,\n\
         \x20           _ => Ok(Self::default()),\n\
         \x20       }\n    }\n\n\
         \x20   /// En Postgres, en la base de datos de `url`.\n\
         \x20   pub async fn postgres(url: &str) -> Result<Self, StoreError> {\n\
         \x20       let db = store::connect(url).await?;\n        Ok(Self {\n",
    );
    for t in &ir.types {
        let _ = writeln!(
            s,
            "            {}: Store::postgres(db.clone()),",
            ident(&t.term)
        );
    }
    s.push_str(
        "        })\n    }\n\n\
         \x20   /// Dónde guarda: \"postgres\" o \"memoria\".\n\
         \x20   pub fn store_name(&self) -> &'static str {\n",
    );
    match ir.types.first() {
        Some(t) => {
            let _ = writeln!(
                s,
                "        match self.{} {{\n            Store::Postgres(_) => \"postgres\",\n            Store::Memory(_) => \"memoria\",\n        }}",
                ident(&t.term)
            );
        }
        None => s.push_str("        \"memoria\"\n"),
    }
    s.push_str("    }\n}\n");
    s
}

/// Pone al día los repositorios de un `state.rs` editado a mano con los de
/// `generated` (el que saldría de las reglas): quita los de términos que ya
/// no están, añade los nuevos tras el último que hay y corrige su tipo. El
/// resto del fichero no se toca.
pub(crate) fn sync_stores(current: &str, generated: &str) -> String {
    let wanted: Vec<(&str, &str)> = generated
        .lines()
        .filter_map(|l| store_decl(l.trim()))
        .collect();
    let has = |n: &str| wanted.iter().any(|(w, _)| *w == n);
    let (mut decls, mut inits) = (BTreeSet::new(), BTreeSet::new());
    let mut out: Vec<String> = Vec::new();
    let (mut last_decl, mut last_init) = (None, None);
    for line in current.lines() {
        let t = line.trim();
        let indent = &line[..line.len() - line.trim_start().len()];
        if let Some((name, _)) = store_decl(t) {
            if let Some((_, ty)) = wanted.iter().find(|(w, _)| *w == name) {
                decls.insert(name.to_owned());
                out.push(format!("{indent}pub {name}: Store<{ty}>,"));
                last_decl = Some((out.len(), indent.to_owned()));
            }
            continue;
        }
        if let Some(name) = store_init(t) {
            if has(name) {
                inits.insert(name.to_owned());
                out.push(line.to_owned());
                last_init = Some((out.len(), indent.to_owned()));
            }
            continue;
        }
        // `match self.<repositorio> {` en `store_name`.
        if let Some(name) = t
            .strip_prefix("match self.")
            .and_then(|r| r.strip_suffix(" {"))
            .filter(|n| is_ident(n) && !has(n))
            && let Some((first, _)) = wanted.first()
        {
            out.push(line.replacen(name, first, 1));
            continue;
        }
        out.push(line.to_owned());
    }
    // Lo nuevo, tras el último de su clase (de abajo arriba, para que los
    // índices sigan valiendo).
    let mut inserts = Vec::new();
    if let Some((at, indent)) = last_decl {
        let lines: Vec<String> = wanted
            .iter()
            .filter(|(n, _)| !decls.contains(*n))
            .map(|(n, ty)| format!("{indent}pub {n}: Store<{ty}>,"))
            .collect();
        inserts.push((at, lines));
    }
    if let Some((at, indent)) = last_init {
        let lines: Vec<String> = wanted
            .iter()
            .filter(|(n, _)| !inits.contains(*n))
            .map(|(n, _)| format!("{indent}{n}: Store::postgres(db.clone()),"))
            .collect();
        inserts.push((at, lines));
    }
    inserts.sort_by_key(|(at, _)| std::cmp::Reverse(*at));
    for (at, lines) in inserts {
        out.splice(at..at, lines);
    }
    let mut s = out.join("\n");
    if current.ends_with('\n') {
        s.push('\n');
    }
    s
}

/// `pub nombre: Store<Tipo>,` → (nombre, Tipo).
fn store_decl(t: &str) -> Option<(&str, &str)> {
    let (name, ty) = t.strip_prefix("pub ")?.split_once(": Store<")?;
    let ty = ty.strip_suffix(">,")?;
    (is_ident(name) && is_ident(ty)).then_some((name, ty))
}

/// `nombre: Store::...,` → nombre.
fn store_init(t: &str) -> Option<&str> {
    let (name, _) = t.split_once(": Store::")?;
    (is_ident(name) && t.ends_with(',')).then_some(name)
}

fn is_ident(s: &str) -> bool {
    let s = s.strip_prefix("r#").unwrap_or(s);
    !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn server_rs(ir: &Ir) -> String {
    let svc = &ir.service;
    let svc_mod = myfactory_ir::snake(svc);
    let mut s = scaffold_header();
    let _ = write!(
        s,
        "//! El servicio gRPC: cada `rpc` llama a su operación en `crate::ops`.\n\n\
         use std::sync::Arc;\n\nuse tonic::{{Request, Response, Status}};\n\n\
         use crate::pb;\nuse crate::pb::{svc_mod}_server::{{{svc}, {svc}Server}};\nuse crate::state::AppState;\n\n\
         pub struct Server {{\n    state: Arc<AppState>,\n}}\n\n\
         pub fn service(state: Arc<AppState>) -> {svc}Server<Server> {{\n    {svc}Server::new(Server {{ state }})\n}}\n\n\
         #[tonic::async_trait]\nimpl {svc} for Server {{\n"
    );
    for op in rpcs(ir) {
        // Con flujo, el código generado; sin él, el del programador.
        let call = if op.flow.is_some() {
            format!("crate::generated::grpc::{}", op.fn_name)
        } else {
            format!("crate::ops::{}::handle", op.fn_name)
        };
        let _ = write!(
            s,
            "    async fn {f}(&self, request: Request<pb::{id}Request>) -> Result<Response<pb::{id}Response>, Status> {{\n        crate::generated::grpc::traced({id:?}, request, |r| {call}(&self.state, r)).await\n    }}\n\n",
            f = op.fn_name,
            id = op.id
        );
    }
    s.push_str("}\n");
    s
}

fn ops_mod(ir: &Ir) -> String {
    let mut s = scaffold_header();
    s.push_str("//! Operaciones del servicio que escribe el programador con lo que hay en\n//! `crate::generated`: las que no tienen flujo, enteras; las que lo tienen,\n//! solo sus pasos `call`.\n\n");
    for op in with_ops(ir) {
        let _ = writeln!(s, "pub mod {};", op.fn_name);
    }
    s
}

fn cargo_toml_api(ir: &Ir) -> String {
    format!(
        "# {MARK}. Si lo editas, borra esta línea para que no se vuelva a generar.\n\
         [package]\nname = {name}\nversion = \"0.1.0\"\nedition = \"2024\"\npublish = false\n\n\
         [dependencies]\n\
         axum = \"0.8\"\n\
         chrono = {{ version = \"0.4\", default-features = false, features = [\"clock\", \"std\", \"serde\"] }}\n\
         rust_decimal = {{ version = \"1\", features = [\"serde\"] }}\n\
         serde = {{ version = \"1\", features = [\"derive\"] }}\nserde_json = \"1\"\n\
         sqlx = {{ version = \"0.9\", default-features = false, features = [\"runtime-tokio\", \"postgres\", \"rust_decimal\", \"chrono\"] }}\n\
         tokio = {{ version = \"1\", features = [\"macros\", \"rt-multi-thread\", \"net\", \"sync\", \"time\"] }}\n\
         # Envío de los logs a myfactory-logs (generated/tracking.rs).\n\
         prost = \"0.14\"\ntonic = \"0.14\"\ntonic-prost = \"0.14\"\n\
         tracing = \"0.1\"\n\
         tracing-subscriber = {{ version = \"0.3\", features = [\"json\", \"env-filter\"] }}\n\
         uuid = {{ version = \"1\", features = [\"v7\"] }}\n\n\
         [dev-dependencies]\ntower = {{ version = \"0.5\", features = [\"util\"] }}\n",
        name = quoted(&ir.module)
    )
}

fn main_rs_api(ir: &Ir) -> String {
    format!(
        "{}//! API HTTP de {module}. Escucha en `PORT` (por defecto 8080); el OpenAPI está en `/openapi.json`.\n\n\
         #[tokio::main]\nasync fn main() -> Result<(), Box<dyn std::error::Error>> {{\n\
         \x20   // Logs en JSON con el trackingId de cada petición.\n\
         \x20   {krate}::generated::tracking::init_logs(\"{module}\");\n\
         \x20   let port: u16 = std::env::var(\"PORT\").ok().and_then(|p| p.parse().ok()).unwrap_or(8080);\n\
         \x20   // Con DATABASE_URL, en Postgres (crea o pone al día sus tablas); sin ella, en memoria.\n\
         \x20   let state = std::sync::Arc::new({krate}::state::AppState::from_env().await?);\n\
         \x20   let listener = tokio::net::TcpListener::bind((\"0.0.0.0\", port)).await?;\n\
         \x20   tracing::info!(port, store = state.store_name(), \"{module} escuchando\");\n\
         \x20   axum::serve(listener, {krate}::generated::http::router(state)).await?;\n    Ok(())\n}}\n",
        scaffold_header(),
        module = ir.module,
        krate = crate_name(&ir.module)
    )
}

fn lib_rs_api(ir: &Ir) -> String {
    format!(
        "{}//! {module}: API HTTP escrita desde sus reglas (`rules/`).\n//! `generated` sale de las reglas sin LLM; `ops` son las operaciones.\n\n\
         pub mod generated;\npub mod ops;\npub mod state;\n",
        scaffold_header(),
        module = ir.module,
    )
}

/// Una operación de una api sin flujo: la escribe el programador, con los
/// tipos del dominio.
fn api_op_stub(op: &OperationIr) -> String {
    let list = |xs: &[String]| {
        if xs.is_empty() {
            "ninguna".to_owned()
        } else {
            xs.join(", ")
        }
    };
    format!(
        "//! {id}: {desc}\n//!\n//! Reglas: {rules}. Decisiones: {decisions}. Errores: {errors}.\n\
         //! Usa `crate::generated`: tipos, reglas y decisiones compiladas, `BusinessError`\n\
         //! y repositorios (`state`). La ruta HTTP y la conversión a JSON ya están.\n\n\
         use crate::generated::errors::OpError;\nuse crate::generated::types::*;\nuse crate::state::AppState;\n\n\
         pub async fn handle(state: &AppState, input: {id}Request) -> Result<{id}Response, OpError> {{\n\
         \x20   let _ = (state, input);\n    Err(OpError::NotImplemented(String::from(\"{id} todavía no está implementada\")))\n}}\n",
        id = op.id,
        desc = op
            .description
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" "),
        rules = list(&op.rules),
        decisions = list(&op.decisions),
        errors = list(&op.errors),
    )
}

fn op_stub(op: &OperationIr) -> String {
    let list = |xs: &[String]| {
        if xs.is_empty() {
            "ninguna".to_owned()
        } else {
            xs.join(", ")
        }
    };
    format!(
        "//! {id}: {desc}\n//!\n//! Reglas: {rules}. Decisiones: {decisions}. Errores: {errors}.\n\
         //! Usa `crate::generated`: tipos, reglas y decisiones compiladas, `BusinessError`,\n\
         //! repositorios (`state`) y conversiones con el .proto.\n\n\
         use tonic::Status;\n\nuse crate::pb;\nuse crate::state::AppState;\n\n\
         pub async fn handle(state: &AppState, request: pb::{id}Request) -> Result<pb::{id}Response, Status> {{\n\
         \x20   let _ = (state, request);\n    Err(Status::unimplemented(\"{id} todavía no está implementada\"))\n}}\n",
        id = op.id,
        desc = op
            .description
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" "),
        rules = list(&op.rules),
        decisions = list(&op.decisions),
        errors = list(&op.errors),
    )
}
