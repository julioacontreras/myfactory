//! El Student: un modelo local que escribe `src/ops/<op>.rs` (docs/llm-plan.md).
//!
//! Un modelo de 1,5B a 3B parámetros no sostiene un bucle largo de
//! herramientas: no imita la conversación del Teacher (Claude), sino su
//! resultado. Recibe un contexto armado por código, sin IA, y devuelve el
//! fichero entero.
//!
//! El mismo armador de contexto ([`build_input`]) sirve para capturar
//! ejemplos ([`capture`]), para entrenar (los ejemplos guardan su salida) y
//! para pedir el código ([`attempt`]): si no, el Student recibiría en
//! producción una entrada distinta de la que aprendió.
//!
//! La entrada lleva la tarea, la firma generada del fichero, el contrato de
//! la operación, las reglas y decisiones que usa o cita (sin su `trace`, que
//! apunta al legacy) y los tipos de `src/generated/` que usa. Nunca código de
//! `legacy/` ni datos.

use std::collections::BTreeSet;
use std::sync::LazyLock;

use myfactory_llm::settings::Choice;
use myfactory_llm::{Message, Request};
use myfactory_proto::distill::v1::{self as dpb, Origin};
use myfactory_proto::memory::v1::ReadFilesRequest;
use regex::Regex;
use serde_json::Value;

use crate::Ctx;
use crate::llmcall::{CallError, Caller};

/// Instrucciones fijas del Student (iguales al capturar y al pedir).
pub const SYSTEM: &str = "Eres el programador de operaciones de MyFactory. Escribes en Rust \
(edición 2024) el fichero `src/ops/<operación>.rs` de un módulo cuyo código sale de sus reglas: \
los tipos, las reglas y decisiones compiladas, los errores y los repositorios ya están en \
`crate::generated` y no se tocan. Partes de la firma generada y la completas: no cambies las \
firmas públicas, llama a las reglas y decisiones generadas en vez de reimplementarlas, devuelve \
los errores de negocio con `BusinessError::X.into()`, usa `tracing` para los logs (nunca \
`println!`) y añade tests con el id de cada regla que cita la tarea en su nombre \
(`r_014_...`). Responde solo con el contenido completo del fichero, sin explicaciones y sin \
bloques ```.";

/// Caracteres de los tipos de `src/generated/` en la entrada.
const MAX_TYPES_CHARS: usize = 30_000;
/// Caracteres de las reglas y decisiones en la entrada.
const MAX_RULES_CHARS: usize = 30_000;

/// Ruta del fichero de una operación.
pub fn op_path(module: &str, op: &str) -> String {
    format!("{module}/src/ops/{op}.rs")
}

/// La operación de una lista de rutas si todas son de `src/ops/` del módulo y
/// son un solo fichero (sin `mod.rs`).
pub fn single_op(module: &str, paths: &[String]) -> Option<String> {
    let prefix = format!("{module}/src/ops/");
    let mut ops = BTreeSet::new();
    for p in paths {
        let rest = p.strip_prefix(&prefix)?;
        let op = rest.strip_suffix(".rs")?;
        if op.contains('/') || op == "mod" || op.is_empty() {
            return None;
        }
        ops.insert(op.to_owned());
    }
    (ops.len() == 1).then(|| ops.into_iter().next().unwrap())
}

/// Las operaciones de un commit que valen como ejemplo: los ficheros de
/// `src/ops/` del módulo (sin `mod.rs`) que toca, si todo lo demás que toca
/// son tests del módulo (`tests/`). Cada operación da un ejemplo, con la
/// misma tarea como contexto y solo su fichero como salida. Vacío si toca
/// otra cosa.
pub fn captured_ops(module: &str, paths: &[String]) -> Vec<String> {
    let tests = format!("{module}/tests/");
    let prefix = format!("{module}/src/ops/");
    let mut ops = BTreeSet::new();
    for p in paths.iter().filter(|p| !p.starts_with(&tests)) {
        let Some(op) = p.strip_prefix(&prefix).and_then(|r| r.strip_suffix(".rs")) else {
            return Vec::new();
        };
        if op.contains('/') || op == "mod" || op.is_empty() {
            return Vec::new();
        }
        ops.insert(op.to_owned());
    }
    ops.into_iter().collect()
}

/// La única operación de un commit que vale como ejemplo (el Teacher
/// programa una a una).
pub fn captured_op(module: &str, paths: &[String]) -> Option<String> {
    let ops = captured_ops(module, paths);
    (ops.len() == 1).then(|| ops.into_iter().next().unwrap())
}

/// La tarea, tal como entra en el contexto.
#[derive(Clone, Debug, Default)]
pub struct TaskText {
    pub title: String,
    pub description: String,
    pub acceptance: Vec<String>,
}

/// Quita lo que apunta al legacy o no ayuda a programar.
fn clean(mut v: Value) -> Value {
    if let Some(o) = v.as_object_mut() {
        for k in ["trace", "confidence", "status"] {
            o.remove(k);
        }
    }
    v
}

static PASCAL: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b[A-Z][A-Za-z0-9]+\b").expect("patrón válido"));
static ITEM: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^pub (?:struct|enum|type|trait) ([A-Za-z0-9_]+)").expect("patrón válido")
});

/// Los `pub struct/enum/type/trait` de primer nivel de un fichero de Rust,
/// con sus atributos y comentarios, por nombre y en orden.
pub fn rust_items(src: &str) -> Vec<(String, String)> {
    let lines: Vec<&str> = src.lines().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < lines.len() {
        let Some(c) = ITEM.captures(lines[i]) else {
            i += 1;
            continue;
        };
        let name = c[1].to_owned();
        let mut start = i;
        while start > 0 && {
            let prev = lines[start - 1];
            prev.starts_with("#[") || prev.starts_with("///")
        } {
            start -= 1;
        }
        let mut end = i;
        if !lines[i].trim_end().ends_with(';') {
            while end < lines.len() && lines[end] != "}" {
                end += 1;
            }
        }
        let end = end.min(lines.len() - 1);
        out.push((name, lines[start..=end].join("\n")));
        i = end + 1;
    }
    out
}

/// Los tipos de `src` cuyo nombre aparece en `used` (y, de rebote, los que
/// esos usan), recortados a `max` caracteres.
pub fn used_types(src: &str, used: &str, max: usize) -> String {
    let items = rust_items(src);
    let mut names: BTreeSet<String> = PASCAL
        .find_iter(used)
        .map(|m| m.as_str().to_owned())
        .collect();
    let mut picked: Vec<usize> = Vec::new();
    // Dos vueltas: los tipos de los campos de lo elegido también cuentan.
    for _ in 0..2 {
        let mut more = Vec::new();
        for (i, (name, text)) in items.iter().enumerate() {
            if names.contains(name) && !picked.contains(&i) {
                picked.push(i);
                more.extend(PASCAL.find_iter(text).map(|m| m.as_str().to_owned()));
            }
        }
        names.extend(more);
    }
    picked.sort();
    let mut out = String::new();
    for i in picked {
        let text = &items[i].1;
        if out.len() + text.len() > max {
            out.push_str("// [recortado]\n");
            break;
        }
        out.push_str(text);
        out.push_str("\n\n");
    }
    out
}

/// Contenido de unos ficheros en un commit; los que no existen se saltan.
/// Devuelve también el commit resuelto.
async fn read_at(
    ctx: &Ctx,
    project: &str,
    commit: &str,
    paths: &[String],
) -> anyhow::Result<(String, Vec<(String, String)>)> {
    let mut out = Vec::new();
    let mut resolved = String::new();
    for p in paths {
        match ctx
            .memory
            .workspace
            .clone()
            .read_files(ReadFilesRequest {
                project_id: project.to_owned(),
                commit: commit.to_owned(),
                paths: vec![p.clone()],
            })
            .await
        {
            Ok(r) => {
                let r = r.into_inner();
                resolved = r.commit;
                for f in r.files {
                    out.push((f.path, String::from_utf8_lossy(&f.content).into_owned()));
                }
            }
            Err(s) if s.code() == tonic::Code::NotFound => {}
            Err(s) => anyhow::bail!("no se pudo leer {p}: {}", s.message()),
        }
    }
    Ok((resolved, out))
}

/// Lo que se le da al Student (y lo que se guarda como entrada del
/// ejemplo). Devuelve la entrada y el commit base resuelto.
pub async fn build_input(
    ctx: &Ctx,
    project: &str,
    base_commit: &str,
    module: &str,
    kind: &str,
    task: &TaskText,
    op: &str,
) -> anyhow::Result<(String, String)> {
    let (_, set) = crate::rules::load(ctx, project, base_commit, module).await?;
    let ir = myfactory_ir::lower(module, &set)
        .map_err(|_| anyhow::anyhow!("las reglas de {module} tienen problemas de tipos"))?;
    let op_ir = ir
        .operations
        .iter()
        .find(|o| o.fn_name == op)
        .ok_or_else(|| anyhow::anyhow!("{op} no es una operación de las reglas de {module}"))?;
    let path = op_path(module, op);
    let stub = myfactory_codegen_rust::generate(module, &set)?
        .into_iter()
        .find(|f| f.path == path)
        .map(|f| f.content)
        .ok_or_else(|| anyhow::anyhow!("{path} no lo escribe el programador"))?;
    let contract = set
        .operation(&op_ir.id)
        .map(|o| clean(serde_json::to_value(o).unwrap_or_default()))
        .unwrap_or_default();

    // Reglas y decisiones: las de la operación y las que cita la tarea.
    let mut texts: Vec<&str> = vec![&task.title, &task.description];
    texts.extend(task.acceptance.iter().map(String::as_str));
    let cited = crate::rules::ids_in(&texts);
    let mut rule_ids: Vec<String> = op_ir.rules.clone();
    let mut decision_ids: Vec<String> = op_ir.decisions.clone();
    for id in cited {
        let list = if id.starts_with('R') {
            &mut rule_ids
        } else {
            &mut decision_ids
        };
        if !list.contains(&id) {
            list.push(id);
        }
    }
    let rules: Vec<Value> = rule_ids
        .iter()
        .filter_map(|id| set.rule(id))
        .map(|r| clean(serde_json::to_value(r).unwrap_or_default()))
        .collect();
    let decisions: Vec<Value> = decision_ids
        .iter()
        .filter_map(|id| set.decision(id))
        .map(|d| clean(serde_json::to_value(d).unwrap_or_default()))
        .collect();
    let mut rules_text = serde_json::to_string_pretty(&serde_json::json!({
        "rules": rules, "decisions": decisions,
    }))
    .unwrap_or_default();
    if rules_text.len() > MAX_RULES_CHARS {
        rules_text = rules_text.chars().take(MAX_RULES_CHARS).collect();
        rules_text.push_str("\n[recortado]");
    }

    // Tipos de src/generated/ que usa la firma o el contrato.
    let generated: Vec<String> = ["types.rs", "errors.rs", "flows.rs"]
        .iter()
        .map(|f| format!("{module}/src/generated/{f}"))
        .collect();
    let (resolved, files) = read_at(ctx, project, base_commit, &generated).await?;
    let used = format!("{stub}\n{contract}");
    let mut types = String::new();
    for (p, content) in &files {
        let picked = used_types(content, &used, MAX_TYPES_CHARS.saturating_sub(types.len()));
        if !picked.trim().is_empty() {
            types.push_str(&format!("// {p}\n{picked}"));
        }
    }

    let mut input = format!(
        "# Tarea\n{}\n\n{}\n",
        task.title.trim(),
        task.description.trim()
    );
    if !task.acceptance.is_empty() {
        input.push_str("\nCriterios de aceptación:\n");
        for a in &task.acceptance {
            input.push_str(&format!("- {a}\n"));
        }
    }
    input.push_str(&format!(
        "\n# Fichero\n`{path}` del módulo `{module}` ({kind}).\n\n# Firma generada\n```rust\n{}\n```\n\n# Operación\n```json\n{}\n```\n\n# Reglas y decisiones\n```json\n{rules_text}\n```\n",
        stub.trim_end(),
        serde_json::to_string_pretty(&contract).unwrap_or_default(),
    ));
    if !types.is_empty() {
        input.push_str(&format!(
            "\n# Tipos de src/generated/ que usa\n```rust\n{}\n```\n",
            types.trim_end()
        ));
    }
    let base = if resolved.is_empty() {
        base_commit.to_owned()
    } else {
        resolved
    };
    Ok((input, base))
}

/// El fichero de la respuesta del Student: sin bloque ``` alrededor.
pub fn file_from_answer(text: &str) -> String {
    let t = text.trim();
    if let Some(rest) = t.strip_prefix("```") {
        let body = rest.split_once('\n').map(|(_, b)| b).unwrap_or("");
        let body = body.trim_end();
        let body = body.strip_suffix("```").unwrap_or(body);
        return format!("{}\n", body.trim_end());
    }
    format!("{t}\n")
}

/// Pide el fichero al Student. `previous` es su respuesta anterior y lo que
/// se le contesta (los errores del build o el motivo del rechazo).
pub async fn ask(
    caller: &mut Caller,
    choice: &Choice,
    input: &str,
    previous: Option<(&str, &str)>,
) -> Result<String, CallError> {
    let mut req = Request::new(choice.model.clone(), SYSTEM);
    req.max_tokens = 8_000;
    req.messages.push(Message::user_text(input));
    if let Some((answer, reply)) = previous {
        req.messages.push(Message {
            role: myfactory_llm::Role::Assistant,
            content: vec![myfactory_llm::Block::Text(answer.to_owned())],
        });
        req.messages.push(Message::user_text(format!(
            "{reply}\n\nCorrígelo y responde otra vez con el fichero completo."
        )));
    }
    let r = caller.call(choice, req).await?;
    Ok(file_from_answer(&r.text()))
}

/// Una tarea que programa el Student.
#[derive(Clone, Debug, Default)]
pub struct Run {
    pub op: String,
    pub path: String,
    pub model_version_id: String,
    pub version: String,
    /// La entrada, armada una vez sobre el commit base del worktree.
    pub input: String,
    pub base: String,
    /// El último fichero que escribió.
    pub last_output: String,
    /// Por qué el verificador rechazó el último (se le dice en el ciclo
    /// siguiente).
    pub rejection: Option<String>,
}

/// La versión activa del Student (id y nombre), si hay.
pub async fn active_version(ctx: &Ctx) -> Option<(String, String)> {
    let client = ctx.distill.clone()?;
    match client
        .clone()
        .get_active_model(dpb::GetActiveModelRequest {})
        .await
    {
        Ok(r) => {
            let r = r.into_inner();
            let v = r.version.filter(|_| r.active)?;
            Some((v.id, v.version))
        }
        Err(e) => {
            tracing::warn!(error = %e.message(), "myfactory-distill no responde: sin Student");
            None
        }
    }
}

/// Un ciclo del Student: pide el fichero, lo escribe y, si no compila, le
/// devuelve los errores una vez. Después siguen las comprobaciones de
/// siempre (build, tests, test por regla y revisión del diff).
pub async fn program(
    caller: &mut Caller,
    choice: &Choice,
    tools_ctx: &mut crate::agents::ToolCtx,
    run: &mut Run,
) -> Result<crate::agents::Attempt, CallError> {
    use crate::agents::Attempt;
    let rejection = run.rejection.take();
    let previous = rejection
        .as_deref()
        .filter(|_| !run.last_output.is_empty())
        .map(|r| (run.last_output.as_str(), r));
    let first = ask(caller, choice, &run.input, previous).await?;
    if let Err(e) = tools_ctx.workspace.write(&run.path, &first) {
        return Ok(Attempt::Blocked(format!(
            "el Student no pudo escribir {}: {e}",
            run.path
        )));
    }
    run.last_output = first.clone();
    let checks = tools_ctx.checks().await;
    if !checks.passed && !checks.infra_error && !checks.out_of_disk() {
        let mut errors = checks.render();
        crate::tools::truncate_bytes(&mut errors, 12_000);
        let reply = format!("El fichero no compila:\n\n{errors}");
        let second = ask(caller, choice, &run.input, Some((&first, &reply))).await?;
        if let Err(e) = tools_ctx.workspace.write(&run.path, &second) {
            return Ok(Attempt::Blocked(format!(
                "el Student no pudo escribir {}: {e}",
                run.path
            )));
        }
        run.last_output = second;
    }
    Ok(Attempt::Done(format!(
        "El Student ({}, versión {}) escribió {}",
        choice.model, run.version, run.path
    )))
}

/// Guarda un intento rechazado del Student. Devuelve su id.
pub async fn record_failure(
    ctx: &Ctx,
    project: &str,
    module: &str,
    task_id: &str,
    run: &Run,
    errors: &str,
) -> Option<String> {
    let client = ctx.distill.clone()?;
    let mut errors = errors.to_owned();
    crate::tools::truncate_bytes(&mut errors, 20_000);
    match client
        .clone()
        .record_failure(dpb::RecordFailureRequest {
            project_id: project.to_owned(),
            module: module.to_owned(),
            operation: run.op.clone(),
            task_id: task_id.to_owned(),
            base_commit: run.base.clone(),
            model_version_id: run.model_version_id.clone(),
            input: run.input.clone(),
            output: run.last_output.clone(),
            errors,
        })
        .await
    {
        Ok(f) => Some(f.into_inner().id),
        Err(e) => {
            tracing::warn!(error = %e.message(), "no se pudo guardar el intento del Student");
            None
        }
    }
}

/// Datos de una tarea integrada para guardarla como ejemplo.
#[derive(Clone, Debug, Default)]
pub struct Capture {
    pub project_id: String,
    pub task_id: String,
    pub module: String,
    pub kind: String,
    pub task: TaskText,
    pub commit: String,
    pub changed: Vec<String>,
    pub origin: i32,
    pub model: String,
    pub cycles: i32,
    pub checks: String,
    pub review: String,
    pub corrects: Vec<String>,
}

/// Por qué una tarea no vale como ejemplo, si no vale.
pub fn skip_reason(kind: &str, module: &str, changed: &[String]) -> Option<String> {
    if !matches!(kind, "service" | "api") {
        return Some(format!("el módulo es {kind}: solo service y api"));
    }
    if captured_ops(module, changed).is_empty() {
        return Some("el commit no toca solo ficheros de src/ops/ (y sus tests)".into());
    }
    None
}

/// Guarda una tarea integrada como ejemplos en myfactory-distill: uno por
/// operación que toca. Su entrada se arma sobre `main` justo antes del
/// commit (`<commit>^`). Un fichero de `src/ops/` que no es una operación de
/// las reglas (una función auxiliar) se salta. Vacío si la tarea no vale.
pub async fn capture(ctx: &Ctx, c: Capture) -> anyhow::Result<Vec<dpb::Example>> {
    let Some(client) = ctx.distill.clone() else {
        return Ok(Vec::new());
    };
    if let Some(why) = skip_reason(&c.kind, &c.module, &c.changed) {
        tracing::debug!(task = %c.task_id, why, "la tarea no es un ejemplo");
        return Ok(Vec::new());
    }
    let mut checks = c.checks.clone();
    crate::tools::truncate_bytes(&mut checks, 4000);
    let mut out = Vec::new();
    for op in captured_ops(&c.module, &c.changed) {
        let path = op_path(&c.module, &op);
        let (_, files) =
            read_at(ctx, &c.project_id, &c.commit, std::slice::from_ref(&path)).await?;
        let Some((_, output)) = files.into_iter().next() else {
            continue;
        };
        let (input, base) = match build_input(
            ctx,
            &c.project_id,
            &format!("{}^", c.commit),
            &c.module,
            &c.kind,
            &c.task,
            &op,
        )
        .await
        {
            Ok(r) => r,
            Err(e) => {
                tracing::debug!(task = %c.task_id, op, error = %e, "la operación no es un ejemplo");
                continue;
            }
        };
        let e = client
            .clone()
            .record_example(dpb::RecordExampleRequest {
                project_id: c.project_id.clone(),
                module: c.module.clone(),
                module_kind: c.kind.clone(),
                operation: op,
                task_id: c.task_id.clone(),
                base_commit: base,
                commit: c.commit.clone(),
                origin: c.origin,
                system: SYSTEM.to_owned(),
                input,
                output,
                model: c.model.clone(),
                cycles: c.cycles,
                checks: checks.clone(),
                review: c.review.clone(),
                corrects_failure_ids: c.corrects.clone(),
            })
            .await
            .map_err(|s| anyhow::anyhow!("myfactory-distill: {}", s.message()))?
            .into_inner();
        out.push(e);
    }
    Ok(out)
}

/// Guarda como ejemplos las tareas ya integradas de un proyecto. Cada una
/// se arma igual que al capturarla al integrar. Devuelve cuántos ejemplos
/// nuevos hubo, cuántos ya estaban y cuántas tareas no valían.
pub async fn backfill(
    ctx: &Ctx,
    project_id: uuid::Uuid,
    tasks: Vec<(crate::store::PlanRow, crate::store::TaskRow)>,
) -> (u32, u32, u32) {
    let (mut new, mut dup, mut skipped) = (0, 0, 0);
    for (plan, t) in tasks {
        let c = Capture {
            project_id: project_id.to_string(),
            task_id: t.id.to_string(),
            module: plan.module_name.clone(),
            kind: plan.module_kind.clone(),
            task: TaskText {
                title: t.title.clone(),
                description: t.description.clone(),
                acceptance: t.acceptance.clone(),
            },
            commit: t.commit.clone(),
            changed: t.changed_paths.clone(),
            origin: origin(&t.profile, false),
            model: t.model.clone(),
            cycles: t.cycles,
            checks: "integrada: pasó build, tests, test por regla y revisión".into(),
            review: "aprobada".into(),
            corrects: Vec::new(),
        };
        match capture(ctx, c).await {
            Ok(examples) if examples.is_empty() => skipped += 1,
            Ok(examples) => {
                for e in examples {
                    if e.duplicate {
                        dup += 1;
                    } else {
                        new += 1;
                    }
                }
            }
            Err(e) => {
                tracing::warn!(error = %e, task = %t.id, "backfill: no se pudo guardar el ejemplo");
                skipped += 1;
            }
        }
    }
    (new, dup, skipped)
}

/// Origen de un ejemplo según quién programó y si el Student falló antes.
pub fn origin(profile: &str, student_failed: bool) -> i32 {
    if profile == myfactory_llm::settings::LOCAL_PROFILE {
        Origin::Student as i32
    } else if student_failed {
        Origin::TeacherCorrection as i32
    } else {
        Origin::Teacher as i32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_op_file_only() {
        let p = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            single_op("pedidos", &p(&["pedidos/src/ops/crear.rs"])),
            Some("crear".into())
        );
        assert_eq!(single_op("pedidos", &p(&["pedidos/src/ops/mod.rs"])), None);
        assert_eq!(
            single_op(
                "pedidos",
                &p(&["pedidos/src/ops/crear.rs", "pedidos/tests/x.rs"])
            ),
            None
        );
        assert_eq!(
            single_op(
                "pedidos",
                &p(&["pedidos/src/ops/a.rs", "pedidos/src/ops/b.rs"])
            ),
            None
        );
        assert_eq!(single_op("pedidos", &[]), None);
    }

    #[test]
    fn captured_ops_one_example_per_operation() {
        let p = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            captured_ops(
                "pedidos",
                &p(&[
                    "pedidos/src/ops/b.rs",
                    "pedidos/src/ops/a.rs",
                    "pedidos/tests/a.rs"
                ])
            ),
            ["a", "b"]
        );
        assert!(
            captured_ops(
                "pedidos",
                &p(&["pedidos/src/ops/a.rs", "pedidos/Cargo.toml"])
            )
            .is_empty()
        );
        assert_eq!(
            captured_op(
                "pedidos",
                &p(&["pedidos/src/ops/a.rs", "pedidos/src/ops/b.rs"])
            ),
            None
        );
    }

    #[test]
    fn captured_op_allows_its_tests() {
        let p = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(
            captured_op(
                "pedidos",
                &p(&["pedidos/src/ops/crear.rs", "pedidos/tests/crear.rs"])
            ),
            Some("crear".into())
        );
        assert_eq!(captured_op("pedidos", &p(&["pedidos/tests/x.rs"])), None);
        assert_eq!(
            captured_op(
                "pedidos",
                &p(&["pedidos/src/ops/crear.rs", "pedidos/src/lib.rs"])
            ),
            None
        );
        assert_eq!(
            captured_op(
                "pedidos",
                &p(&["pedidos/src/ops/crear.rs", "otro/tests/x.rs"])
            ),
            None
        );
    }

    #[test]
    fn picks_used_types_with_their_fields() {
        let src = "\
/// Un pedido.
#[derive(Debug, Clone)]
pub struct Order {
    pub id: String,
    pub status: OrderStatus,
}

#[derive(Debug, Clone, Copy)]
pub enum OrderStatus {
    Open,
    Paid,
}

pub struct Unused {
    pub x: i32,
}

pub type Money = i64;
";
        let items = rust_items(src);
        assert_eq!(
            items.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>(),
            ["Order", "OrderStatus", "Unused", "Money"]
        );
        let picked = used_types(src, "fn handle(o: Order) -> Money", 10_000);
        assert!(picked.contains("/// Un pedido.\n#[derive(Debug, Clone)]\npub struct Order {"));
        assert!(
            picked.contains("pub enum OrderStatus"),
            "el tipo de un campo"
        );
        assert!(picked.contains("pub type Money = i64;"));
        assert!(!picked.contains("Unused"));
    }

    #[test]
    fn strips_code_fences() {
        assert_eq!(file_from_answer("```rust\nfn a() {}\n```"), "fn a() {}\n");
        assert_eq!(file_from_answer("fn a() {}"), "fn a() {}\n");
    }

    #[test]
    fn origin_by_profile() {
        assert_eq!(origin("local", false), Origin::Student as i32);
        assert_eq!(origin("standard", true), Origin::TeacherCorrection as i32);
        assert_eq!(origin("standard", false), Origin::Teacher as i32);
    }
}
