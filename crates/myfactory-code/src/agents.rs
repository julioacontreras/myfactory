//! Los tres roles: planificador, programador y verificador.

use std::sync::Arc;

use myfactory_llm::settings::Choice;
use myfactory_llm::{Block, Effort, Message, Request, Role, StopReason};
use myfactory_proto::memory::v1::FindSymbolsRequest;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::Ctx;
use crate::llmcall::{CallError, Caller};
use crate::sandbox::{CheckReport, CheckRequest};
use crate::store::NewTask;
use crate::tools::{self, Workspace};

// --- Planificador ----------------------------------------------------------------

pub const PLANNER_SYSTEM: &str = "Eres el planificador de una fábrica de software. Conviertes \
el plan de un módulo de un proyecto en tareas que programarán agentes, cada una en su propia \
rama y sin ver el trabajo de las demás hasta que se integren.

El repositorio del proyecto tiene una carpeta por módulo y la carpeta legacy/ con el código \
importado. Las tareas solo pueden crear o modificar ficheros dentro de la carpeta del módulo \
que se indica. legacy/ y los otros módulos son de solo lectura: sirven de referencia y para \
respetar sus contratos.

Reglas para las tareas:
- Cada tarea es un cambio coherente y verificable que deja el código compilando y con los \
tests pasando. Ni tan grande que no se pueda revisar de una vez, ni tan pequeña que no \
aporte nada por sí sola.
- `files` lista los ficheros que la tarea creará o modificará, con rutas relativas a la raíz \
del repositorio, y todas dentro de la carpeta del módulo. Dos tareas que tocan los mismos \
ficheros no pueden ir en paralelo: si una necesita el resultado de otra, ponla en \
`depends_on`.
- `acceptance_criteria` son comprobaciones concretas que un revisor puede verificar leyendo \
el diff o ejecutando los tests.
- `complexity`: low (cambio local y mecánico), medium (varios ficheros o lógica nueva) o high \
(diseño, concurrencia, seguridad o cambios transversales).
- `depends_on` solo puede citar tareas anteriores de la lista (por su número).
- Escribe títulos, descripciones y criterios en español.
- Si una parte del plan necesita una decisión humana que no está tomada, no la inventes: \
crea una tarea que deje el código preparado y explica la decisión pendiente en su descripción.

El módulo se escribe desde cero a partir de sus reglas (<reglas>), aprobadas, y con el stack \
indicado (<stack>); el plan (<plan>) da el contexto y lo que las reglas no dicen (estilo, \
detalles de pantallas, no funcionales). Si sale de un legacy, aunque esté en otro lenguaje:
- Si el stack dice que el esqueleto, los tipos y las reglas ya están generados (un \
`service`), no hay tarea de esqueleto ni de tipos ni de reglas. <generado> dice qué queda \
por operación: las generadas enteras no llevan tarea; para las que tienen pasos `call`, una \
tarea escribe esas funciones en `src/ops/<op>.rs` (las firmas ya están) con sus tests; las \
que no tienen flujo se escriben enteras en `src/ops/<op>.rs` con sus tests de integración en \
`tests/`. Se pueden agrupar operaciones relacionadas, y las tareas pueden ir en paralelo si \
no comparten ficheros. Si <generado> separa los endpoints nuevos de los ya implementados, \
solo los nuevos llevan tareas: los ya implementados no se tocan.
- Si no, la primera tarea crea el esqueleto del proyecto con ese stack, de modo que compile y \
pasen los tests. Las demás dependen de ella.
- Cada tarea dice en su descripción los ids que implementa o usa: operaciones (ConfirmOrder), \
reglas (R-001) y decisiones (D-001). Entre todas las tareas se cubren todas las \
operaciones, y las reglas y decisiones que no estén ya generadas.
- Cada regla y cada fila de decisión que implementa una tarea tiene al menos un test con su id \
en el nombre (r_001_..., d_001_...): ponlo en sus criterios de aceptación. Las generadas ya \
tienen tests.
- rules/, proto/ y src/generated/ del módulo no se tocan: no las pongas en `files`.
- legacy/ solo sirve para entender un caso: no se copia ni se traduce línea a línea.";

/// Lo que se añade al planificador si el proyecto usa el Student
/// (`distill.use_student`; docs/patch-student.md): el Student solo rellena una
/// función que sigue con `NotImplemented` y no escribe tests, así que la
/// implementación y los tests van en tareas distintas.
pub const STUDENT_PLANNING: &str = "Este proyecto usa el Student: un modelo local pequeño que \
programa tareas `low` que rellenan una sola función de `src/ops/<op>.rs` cuya firma ya está \
generada, sin escribir tests. Para que haga esa parte del trabajo:
- Para cada operación con pasos `call`, una tarea `low` por función: «Implementa \
`nombre_de_la_funcion` en <fichero>». Nombra solo esa función (entre comillas invertidas), \
cita sus reglas y decisiones y dice qué tiene que hacer. Sus criterios de aceptación no piden \
tests: dicen lo que hace la función y que `cargo build` y `cargo test` pasan.
- Los tests de esas funciones (los r_001_..., d_001_... y los demás que pedirías) van en una \
tarea aparte, `medium`, que depende de las de implementación y pone esos tests en sus \
criterios. Puede agrupar los tests de una operación.
- Las funciones de un mismo fichero tocan el mismo fichero: encadénalas con `depends_on`.
- Lo demás (operaciones sin flujo, cambios en varios ficheros) se planifica como siempre.";

/// El sistema del planificador del plan de un módulo, con el apartado del
/// Student si el proyecto lo usa.
pub fn planner_system(student: bool) -> String {
    if student {
        format!("{PLANNER_SYSTEM}\n\n{STUDENT_PLANNING}")
    } else {
        PLANNER_SYSTEM.to_owned()
    }
}

/// Planificador de un cambio pedido con un prompt sobre un módulo que ya
/// tiene código.
pub const CHANGE_SYSTEM: &str = "Eres el planificador de una fábrica de software. Una persona \
pide un cambio (<cambio>) en un módulo de un proyecto que ya está escrito. Lo conviertes en \
tareas que programarán agentes, cada una en su propia rama y sin ver el trabajo de las demás \
hasta que se integren.

El repositorio del proyecto tiene una carpeta por módulo y la carpeta legacy/ con el código \
importado. Las tareas solo pueden crear o modificar ficheros dentro de la carpeta del módulo \
que se indica. legacy/ y los otros módulos son de solo lectura: sirven de referencia y para \
respetar sus contratos.

Reglas para las tareas:
- Planifica solo el cambio pedido, sobre el código que ya existe (<ficheros>). No rehagas el \
módulo, no hay tarea de esqueleto y no toques lo que el cambio no necesita.
- Usa el menor número de tareas: normalmente una; más solo si el cambio tiene partes \
independientes o demasiado grandes para revisarse de una vez.
- Cada tarea deja el código compilando y con los tests pasando, y añade o ajusta los tests \
del comportamiento que cambia.
- `files` lista los ficheros que la tarea creará o modificará, con rutas relativas a la raíz \
del repositorio, y todas dentro de la carpeta del módulo. Dos tareas que tocan los mismos \
ficheros no pueden ir en paralelo: si una necesita el resultado de otra, ponla en \
`depends_on`.
- `acceptance_criteria` son comprobaciones concretas que un revisor puede verificar leyendo \
el diff o ejecutando los tests.
- `complexity`: low (cambio local y mecánico), medium (varios ficheros o lógica nueva) o high \
(diseño, concurrencia, seguridad o cambios transversales).
- `depends_on` solo puede citar tareas anteriores de la lista (por su número).
- La descripción de cada tarea explica qué hay que cambiar y por qué, citando el cambio \
pedido, para que el programador no necesite más contexto.
- Escribe títulos, descripciones y criterios en español.
- Si el cambio necesita una decisión humana que no está tomada, no la inventes: dilo en la \
descripción de la tarea.
- Si el módulo se escribe desde reglas (<reglas>), respeta su stack (<stack>). rules/, \
proto/ y src/generated/ del módulo no se tocan: no las pongas en `files`. Si el cambio pide \
cambiar una regla o el contrato, explica en la descripción que hay que cambiar las reglas y \
regenerar, y limita la tarea al código que sí se puede tocar.";

/// Quebrar una tarea demasiado grande en subtareas.
pub const SPLIT_SYSTEM: &str = "Eres el planificador de una fábrica de software. Una tarea \
de un módulo (<tarea>) es demasiado grande para que un agente la programe y la revise de una \
vez. La quiebras en subtareas más pequeñas que la sustituyen. Cada subtarea la programa un \
agente en su propia rama y sin ver el trabajo de las demás hasta que se integren.

El repositorio del proyecto tiene una carpeta por módulo y la carpeta legacy/ con el código \
importado. Las subtareas solo pueden crear o modificar ficheros dentro de la carpeta del \
módulo que se indica. legacy/ y los otros módulos son de solo lectura.

Reglas para las subtareas:
- Entre 2 y 6 subtareas que, juntas, hacen exactamente lo que falta de la tarea: toda su \
descripción y todos sus criterios de aceptación que aún no se cumplen, sin añadir trabajo \
nuevo. Cada uno de esos criterios queda en alguna subtarea.
- Cada subtarea es un cambio coherente y verificable que deja el código compilando y con los \
tests pasando, y es claramente más pequeña que la tarea original.
- <contenido_actual> trae los ficheros de la tarea tal como están ahora. Parte de lo que \
pedía puede estar ya hecho: no hagas subtareas para eso, y redacta cada subtarea desde lo que \
hay (\"añade X a mod.rs\", no \"crea mod.rs\" si ya existe). Un criterio que ya se cumple no \
hace falta repartirlo.
- Si se indica por qué la tarea no salió (<motivo>), quiébrala de modo que ese problema quede \
aislado en una subtarea pequeña.
- Si la persona da una indicación de cómo quebrarla (<indicacion>), síguela.
- `files` lista los ficheros que la subtarea creará o modificará, con rutas relativas a la \
raíz del repositorio, y todas dentro de la carpeta del módulo. Dos subtareas que tocan los \
mismos ficheros no pueden ir en paralelo: si una necesita el resultado de otra, ponla en \
`depends_on`.
- `acceptance_criteria` son comprobaciones concretas que un revisor puede verificar leyendo \
el diff o ejecutando los tests.
- `complexity`: low (cambio local y mecánico), medium (varios ficheros o lógica nueva) o high \
(diseño, concurrencia, seguridad o cambios transversales).
- `depends_on` solo puede citar subtareas anteriores de la lista (por su número, empezando \
en 1). Las dependencias de la tarea original ya están hechas antes de empezar: no las cites.
- La descripción de cada subtarea explica qué hay que hacer, con los ids de operaciones, \
reglas y decisiones que cita la tarea original, para que el programador no necesite más \
contexto.
- Escribe títulos, descripciones y criterios en español.
- rules/, proto/ y src/generated/ del módulo no se tocan: no las pongas en `files`.";

/// Máximo de subtareas al quebrar una tarea.
pub const MAX_SPLIT: usize = 6;

/// Las subtareas de una tarea quebrada: entre 2 y [`MAX_SPLIT`].
pub fn check_split(tasks: &[NewTask]) -> Result<(), String> {
    match tasks.len() {
        0 | 1 => Err("hay que quebrarla en al menos 2 subtareas".into()),
        n if n > MAX_SPLIT => Err(format!(
            "demasiadas subtareas ({n}); el máximo es {MAX_SPLIT}"
        )),
        _ => Ok(()),
    }
}

/// Contexto para quebrar una tarea: el módulo, sus ficheros, la tarea, por
/// qué no salió (`problem`, vacío si no se sabe) y la indicación de la
/// persona (`hint`, vacía si no hay).
pub fn split_prompt(
    module_dir: &str,
    task: &crate::store::TaskRow,
    files: &[String],
    current: &[(String, String)],
    problem: &str,
    hint: &str,
) -> String {
    let listing = listing(files);
    let bullets = |v: &[String]| {
        v.iter()
            .map(|x| format!("- {x}"))
            .collect::<Vec<_>>()
            .join("\n")
    };
    let mut out = format!(
        "<modulo>\nCarpeta del módulo: {module_dir}/\n</modulo>\n\n<ficheros>\n{listing}\n</ficheros>\n\n\
         <tarea>\nTítulo: {}\nComplejidad: {}\n\nDescripción:\n{}\n\nFicheros previstos:\n{}\n\n\
         Criterios de aceptación:\n{}\n</tarea>\n\n",
        task.title,
        task.complexity,
        task.description.trim(),
        bullets(&task.files),
        bullets(&task.acceptance),
    );
    if !current.is_empty() {
        out.push_str("<contenido_actual>\n");
        for (path, body) in current {
            out.push_str(&format!("<fichero ruta=\"{path}\">\n{body}\n</fichero>\n"));
        }
        out.push_str("</contenido_actual>\n\n");
    }
    if !problem.trim().is_empty() {
        out.push_str(&format!("<motivo>\n{}\n</motivo>\n\n", problem.trim()));
    }
    if !hint.trim().is_empty() {
        out.push_str(&format!("<indicacion>\n{}\n</indicacion>\n\n", hint.trim()));
    }
    out.push_str("Quiebra la tarea en subtareas siguiendo las reglas.");
    out
}

/// El listado de ficheros para un prompt (como mucho 1500).
fn listing(files: &[String]) -> String {
    let mut listing = files
        .iter()
        .take(1500)
        .cloned()
        .collect::<Vec<_>>()
        .join("\n");
    if files.len() > 1500 {
        listing.push_str(&format!("\n[{} ficheros más]", files.len() - 1500));
    }
    listing
}

#[derive(Deserialize, Debug)]
struct PlannedTask {
    title: String,
    description: String,
    files: Vec<String>,
    acceptance_criteria: Vec<String>,
    complexity: String,
    depends_on: Vec<i64>,
}

#[derive(Deserialize, Debug)]
struct PlannerOutput {
    tasks: Vec<PlannedTask>,
}

pub fn planner_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "tasks": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "title": {"type": "string"},
                        "description": {"type": "string"},
                        "files": {"type": "array", "items": {"type": "string"}},
                        "acceptance_criteria": {"type": "array", "items": {"type": "string"}},
                        "complexity": {"type": "string", "enum": ["low", "medium", "high"]},
                        "depends_on": {"type": "array", "items": {"type": "integer"}}
                    },
                    "required": ["title", "description", "files", "acceptance_criteria", "complexity", "depends_on"],
                    "additionalProperties": false
                }
            }
        },
        "required": ["tasks"],
        "additionalProperties": false
    })
}

/// Máximo de tareas por plan.
pub const MAX_TASKS: usize = 60;

/// Valida la salida del planificador y la convierte en tareas.
pub fn parse_plan(text: &str) -> Result<Vec<NewTask>, String> {
    let out: PlannerOutput =
        serde_json::from_str(text).map_err(|e| format!("respuesta no válida: {e}"))?;
    if out.tasks.is_empty() {
        return Err("el planificador no propuso ninguna tarea".into());
    }
    if out.tasks.len() > MAX_TASKS {
        return Err(format!(
            "demasiadas tareas ({}); el máximo es {MAX_TASKS}",
            out.tasks.len()
        ));
    }
    let mut tasks = Vec::new();
    for (i, t) in out.tasks.into_iter().enumerate() {
        let seq = i as i32 + 1;
        if t.title.trim().is_empty() {
            return Err(format!("la tarea {seq} no tiene título"));
        }
        if t.files.is_empty() {
            return Err(format!(
                "la tarea {seq} no dice qué ficheros crea o modifica"
            ));
        }
        let mut files = Vec::new();
        for f in t.files {
            match tools::clean_path(&f) {
                Ok(p) if !p.is_empty() => files.push(p),
                _ => return Err(format!("la tarea {seq} tiene una ruta no válida: {f}")),
            }
        }
        let mut deps: Vec<i32> = t.depends_on.iter().map(|d| *d as i32).collect();
        deps.sort();
        deps.dedup();
        if let Some(d) = deps.iter().find(|d| **d < 1 || **d >= seq) {
            return Err(format!("la tarea {seq} depende de {d}, que no es anterior"));
        }
        if !["low", "medium", "high"].contains(&t.complexity.as_str()) {
            return Err(format!("complejidad no válida en la tarea {seq}"));
        }
        tasks.push(NewTask {
            seq,
            title: t.title.trim().chars().take(200).collect(),
            description: t.description.trim().to_owned(),
            files,
            acceptance: t
                .acceptance_criteria
                .into_iter()
                .map(|c| c.trim().to_owned())
                .filter(|c| !c.is_empty())
                .collect(),
            complexity: t.complexity,
            depends_on: deps,
        });
    }
    Ok(tasks)
}

/// Comprueba que todas las tareas escriben dentro de la carpeta del módulo.
pub fn check_module_files(tasks: &[NewTask], module_dir: &str) -> Result<(), String> {
    if module_dir.is_empty() {
        return Ok(());
    }
    let prefix = format!("{module_dir}/");
    for t in tasks {
        if let Some(f) = t.files.iter().find(|f| !f.starts_with(&prefix)) {
            return Err(format!(
                "la tarea {} toca {f}, que está fuera de la carpeta del módulo ({module_dir}/)",
                t.seq
            ));
        }
    }
    Ok(())
}

/// Contexto del planificador: módulo, plan, análisis, ficheros del módulo y,
/// si se escribe desde reglas, el stack y las reglas (`rules`, ya con sus
/// etiquetas; vacío si no).
pub fn planner_prompt(
    module_dir: &str,
    plan_markdown: &str,
    analysis: &Value,
    files: &[String],
    rules: &str,
) -> String {
    let mut listing = files
        .iter()
        .take(1500)
        .cloned()
        .collect::<Vec<_>>()
        .join("\n");
    if files.len() > 1500 {
        listing.push_str(&format!("\n[{} ficheros más]", files.len() - 1500));
    }
    // El plan sin las instrucciones de su plantilla.
    let plan_markdown = if myfactory_rules::plan::is_blank(plan_markdown) {
        "Sin plan escrito: sigue las reglas y el stack.".to_owned()
    } else {
        myfactory_rules::plan::without_comments(plan_markdown)
    };
    format!(
        "<modulo>\nCarpeta del módulo: {module_dir}/\n</modulo>\n\n{rules}<plan>\n{plan_markdown}\n</plan>\n\n\
         <analisis>\n{}\n</analisis>\n\n<ficheros>\n{listing}\n</ficheros>\n\n\
         Divide el plan en tareas siguiendo las reglas.",
        serde_json::to_string_pretty(analysis).unwrap_or_default()
    )
}

/// Contexto del planificador de un cambio pedido: módulo, reglas y stack
/// (`rules`, ya con sus etiquetas; vacío si no), el cambio y los ficheros
/// del módulo.
pub fn change_prompt(module_dir: &str, request: &str, files: &[String], rules: &str) -> String {
    let mut listing = files
        .iter()
        .take(1500)
        .cloned()
        .collect::<Vec<_>>()
        .join("\n");
    if files.len() > 1500 {
        listing.push_str(&format!("\n[{} ficheros más]", files.len() - 1500));
    }
    format!(
        "<modulo>\nCarpeta del módulo: {module_dir}/\n</modulo>\n\n{rules}<ficheros>\n{listing}\n</ficheros>\n\n\
         <cambio>\n{}\n</cambio>\n\n\
         Divide el cambio en tareas siguiendo las reglas.",
        request.trim()
    )
}

/// Pide las tareas al planificador. `system` es `PLANNER_SYSTEM` (el plan
/// completo del módulo), `CHANGE_SYSTEM` (un cambio pedido) o `SPLIT_SYSTEM`
/// (quebrar una tarea). `check` valida las tareas además de `parse_plan`; si
/// no valen, vuelven al modelo con el motivo.
pub async fn plan(
    caller: &mut Caller,
    choice: &Choice,
    system: &str,
    prompt: String,
    check: impl Fn(&[NewTask]) -> Result<(), String>,
) -> Result<Vec<NewTask>, CallError> {
    let mut req = Request::new(&choice.model, system);
    req.messages.push(Message::user_text(prompt));
    req.max_tokens = 32_000;
    req.effort = Some(Effort::High);
    req.json_schema = Some(planner_schema());
    // Una respuesta que no vale (una tarea vacía, una ruta fuera del módulo)
    // vuelve al modelo con el motivo, una vez.
    let mut last = String::new();
    for attempt in 0..2 {
        let resp = caller.call(choice, req.clone()).await?;
        match resp.stop_reason {
            StopReason::Refusal { category } => {
                return Err(CallError::Limit(format!(
                    "el modelo rechazó planificar ({})",
                    category.unwrap_or_else(|| "sin categoría".into())
                )));
            }
            StopReason::MaxTokens => {
                return Err(CallError::Limit(
                    "el plan es demasiado largo para una respuesta: divídelo".into(),
                ));
            }
            _ => {}
        }
        match parse_plan(&resp.text()).and_then(|t| check(&t).map(|()| t)) {
            Ok(tasks) => return Ok(tasks),
            Err(e) if attempt == 0 => {
                req.messages.push(resp.message.clone());
                req.messages.push(Message::user_text(format!(
                    "Esa respuesta no vale: {e}. Vuelve a dividir el plan en tareas con el formato pedido: cada una con un título y una descripción que digan qué hace y los ficheros que toca."
                )));
                last = e;
            }
            Err(e) => last = e,
        }
    }
    Err(CallError::Other(anyhow::anyhow!(
        "el planificador no dio un plan válido: {last}"
    )))
}

// --- Programador ------------------------------------------------------------------

pub const PROGRAMMER_SYSTEM: &str = "Eres un programador de una fábrica de software. Trabajas \
en una copia del repositorio para una sola tarea de un módulo. Solo puedes actuar con las \
herramientas: no hay terminal, ni git, ni red.

El repositorio tiene una carpeta por módulo y la carpeta legacy/ con el código importado. \
Puedes leer todo, pero solo puedes escribir dentro de la carpeta de tu módulo, que se indica \
en la tarea. legacy/ y los otros módulos son de referencia: respeta sus contratos.

Cómo trabajar:
- Antes de cambiar nada, entiende el código: lista, busca y lee los ficheros relacionados.
- Cambia solo lo que pide la tarea. Respeta el estilo, la estructura y las convenciones del \
código existente. No reformatees ni reorganices lo que no tocas.
- Lee un fichero antes de editarlo. Para cambios pequeños usa edit_file; write_file para \
ficheros nuevos o reescrituras completas.
- Añade o actualiza tests cuando el proyecto los tenga.
- Cuando creas que has terminado, ejecuta run_checks y corrige lo que falle.
- Termina con un resumen breve de lo que cambiaste y por qué, sin llamar a más herramientas.
- Si la tarea es imposible o necesita una decisión que no puedes tomar, dilo en el resumen \
en vez de inventar.

Si la tarea trae <stack>, el módulo se escribe desde sus reglas (<módulo>/rules/):
- Lee en rules/ las reglas, decisiones y operaciones que cita la tarea antes de programar.
- Usa ese stack aunque el legacy esté en otro lenguaje. legacy/ solo sirve para entender un \
caso: no copies su código.
- Cada regla y cada fila de decisión que implementes tiene un test con su id en el nombre \
(r_014_..., d_002_...). El verificador lo comprueba.
- rules/ y proto/ no se pueden cambiar. Si una regla está mal o falta, dilo en el resumen.";

/// Mensaje inicial del programador. `stack` está vacío si el módulo no se
/// escribe desde reglas.
pub fn task_brief(
    module_dir: &str,
    title: &str,
    description: &str,
    files: &[String],
    acceptance: &[String],
    stack: &str,
) -> String {
    let module = if module_dir.is_empty() {
        String::new()
    } else {
        format!("Carpeta de tu módulo: {module_dir}/\n\n")
    };
    let list = |xs: &[String]| {
        if xs.is_empty() {
            "- (sin especificar)".to_owned()
        } else {
            xs.iter()
                .map(|x| format!("- {x}"))
                .collect::<Vec<_>>()
                .join("\n")
        }
    };
    let stack = if stack.is_empty() {
        String::new()
    } else {
        format!(
            "\n\n<stack>\n{stack}\n\nReglas del módulo: {module_dir}/rules/ (solo lectura).\n</stack>"
        )
    };
    format!(
        "<tarea>\n# {title}\n\n{module}{description}\n\nFicheros previstos:\n{}\n\nCriterios de aceptación:\n{}\n</tarea>{stack}",
        list(files),
        list(acceptance)
    )
}

/// Lo que se añade a la tarea cuando el módulo ya no pasa sus comprobaciones
/// antes de empezar. Lo leen el programador y el revisor: sin esto el
/// programador tarda varios turnos en descubrir que los errores no son suyos
/// y el revisor rechaza los arreglos por salirse de los ficheros previstos.
pub fn broken_base(module_dir: &str, base: &CheckReport) -> String {
    let module = if module_dir.is_empty() {
        "el proyecto".to_owned()
    } else {
        format!("{module_dir}/")
    };
    format!(
        "<base_rota>\nAntes de empezar esta tarea, las comprobaciones de {module} ya fallan: no lo \
         ha causado la tarea. Suele pasar cuando el código se regenera desde las reglas y el \
         código escrito a mano se queda con los tipos o nombres antiguos.\n\n\
         La tarea no puede pasar sin que el módulo vuelva a compilar y a pasar sus tests, así que \
         arreglar estos errores forma parte de ella, aunque estén en ficheros que no son los \
         previstos: adapta el código escrito a mano a lo que hay ahora (el código generado, \
         rules/ y proto/ no se tocan). El revisor acepta esos arreglos.\n\n{}</base_rota>",
        base.render()
    )
}

/// Lo que ve el planificador cuando el módulo ya no compila al planificar:
/// la fábrica pone por delante una tarea que lo arregla, así que el plan no
/// debe incluir ese arreglo ni dividir tareas por culpa de él.
pub fn broken_base_for_planner(base: &CheckReport) -> String {
    format!(
        "<base_rota>\nEl módulo, tal como está, ya no pasa sus comprobaciones (abajo, qué falla). \
         La fábrica añade por delante una tarea que lo arregla y de la que dependen todas las \
         demás: no la incluyas en el plan, no repartas el arreglo entre tus tareas y planifícalas \
         suponiendo que el módulo compila y pasa sus tests.\n\nFallos: {}\n</base_rota>\n\n",
        base.failures()
    )
}

/// La tarea que devuelve el módulo a verde cuando la base está rota: el
/// código escrito a mano se adapta al generado (que no se toca).
pub fn base_repair_task(module_dir: &str, base: &CheckReport) -> NewTask {
    let module = if module_dir.is_empty() {
        "el proyecto".to_owned()
    } else {
        format!("{module_dir}/")
    };
    let mut files = files_in_errors(module_dir, base);
    if files.is_empty() && !module_dir.is_empty() {
        files.push(format!("{module_dir}/src"));
    }
    NewTask {
        seq: 1,
        title: "Arreglar la base: que el módulo vuelva a compilar y a pasar sus tests".into(),
        description: format!(
            "Antes de este plan, las comprobaciones de {module} ya fallan. Suele pasar cuando el \
             código se regenera desde las reglas y el código escrito a mano se queda con los \
             tipos o nombres antiguos (campos renombrados, tipos o variantes que ya no existen).\n\n\
             Adapta el código escrito a mano a lo que hay ahora, sin añadir funcionalidad nueva. \
             El código generado, rules/ y proto/ no se tocan. Si algo escrito a mano ya no tiene \
             sentido con las reglas actuales, déjalo con el comportamiento más cercano y anótalo \
             en INCIDENCIAS.md.\n\nFallos: {}",
            base.failures()
        ),
        files,
        acceptance: vec![
            "`build` y `test` del módulo pasan".into(),
            "No cambia el código generado, rules/ ni proto/".into(),
            "No borra ni debilita tests existentes para que pasen".into(),
        ],
        complexity: "high".into(),
        depends_on: Vec::new(),
    }
}

/// Pone `repair` como tarea 1: las del planificador corren un número y todas
/// dependen, directa o indirectamente, de ella.
pub fn with_repair_first(repair: NewTask, tasks: Vec<NewTask>) -> Vec<NewTask> {
    let mut out = vec![NewTask {
        seq: 1,
        depends_on: Vec::new(),
        ..repair
    }];
    for mut t in tasks {
        t.seq += 1;
        for d in &mut t.depends_on {
            *d += 1;
        }
        if t.depends_on.is_empty() {
            t.depends_on.push(1);
        }
        out.push(t);
    }
    out
}

/// Ficheros del módulo que salen en los errores (` --> auth/src/x.rs:3:5`
/// o ` --> src/x.rs:3:5`), sin repetir y en orden de aparición.
fn files_in_errors(module_dir: &str, base: &CheckReport) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for m in &base.modules {
        for st in m.steps.iter().filter(|s| !s.ok) {
            for line in st.output.lines() {
                let Some(rest) = line.trim_start().strip_prefix("--> ") else {
                    continue;
                };
                let path = rest.split(':').next().unwrap_or("").trim();
                if path.is_empty() || path.starts_with('/') || path.contains("generated/") {
                    continue;
                }
                let full = if module_dir.is_empty() || path.starts_with(&format!("{module_dir}/")) {
                    path.to_owned()
                } else {
                    format!("{module_dir}/{path}")
                };
                if !out.contains(&full) {
                    out.push(full);
                }
            }
        }
    }
    out
}

/// Si el módulo falla solo por el código que sale de las reglas (el .proto o
/// `src/generated/`), ningún programador lo puede arreglar: esas carpetas
/// están protegidas. Devuelve por qué, para parar en vez de crear una tarea
/// que agota sus ciclos. `None` si algún error está en lo escrito a mano o no
/// se sabe dónde está.
pub fn generated_is_broken(module_dir: &str, base: &CheckReport) -> Option<String> {
    let places = error_places(module_dir, base);
    if places.is_empty() {
        return None;
    }
    let protected = crate::rules::protected(module_dir);
    let all_generated = places.iter().all(|p| {
        protected
            .iter()
            .any(|d| p == d || p.starts_with(&format!("{d}/")))
    });
    all_generated.then(|| {
        format!(
            "el código generado desde las reglas no compila ({}). Es un fallo del generador o \
             de las reglas: un programador no puede tocar proto/ ni src/generated/, así que no se \
             crea una tarea para arreglarlo. Corregido el generador o las reglas, lanza un plan \
             nuevo: el código se regenera al planificar (reintentar o volver a aprobar este no lo \
             regenera). Fallo: {}",
            places.join(", "),
            base.failures()
        )
    })
}

/// Ficheros del módulo donde están los errores (no los avisos): los ` --> `
/// que siguen a una línea `error…` y el .proto que rechaza protoc.
fn error_places(module_dir: &str, base: &CheckReport) -> Vec<String> {
    let full = |path: &str| {
        if module_dir.is_empty() || path.starts_with(&format!("{module_dir}/")) {
            path.to_owned()
        } else {
            format!("{module_dir}/{path}")
        }
    };
    let mut out: Vec<String> = Vec::new();
    let mut push = |p: String| {
        if !out.contains(&p) {
            out.push(p);
        }
    };
    for m in &base.modules {
        for st in m.steps.iter().filter(|s| !s.ok) {
            let mut in_error = false;
            for line in st.output.lines() {
                let t = line.trim_start();
                if let Some(i) = t.find("protoc failed: ") {
                    let rest = &t[i + "protoc failed: ".len()..];
                    let path = rest.split(':').next().unwrap_or("").trim();
                    if !path.is_empty() && !path.starts_with('/') {
                        push(full(path));
                    }
                    continue;
                }
                if t.starts_with("error") {
                    in_error = true;
                } else if t.starts_with("warning") {
                    in_error = false;
                } else if in_error && let Some(rest) = t.strip_prefix("--> ") {
                    let path = rest.split(':').next().unwrap_or("").trim();
                    if !path.is_empty() && !path.starts_with('/') {
                        push(full(path));
                    }
                }
            }
        }
    }
    out
}

/// Cómo acabó un intento del programador.
#[derive(Debug, PartialEq)]
pub enum Attempt {
    /// Terminó con un resumen.
    Done(String),
    /// Se agotó un límite o el modelo se negó: bloquear.
    Blocked(String),
    Cancelled,
}

/// Contexto de las herramientas del programador.
pub struct ToolCtx {
    pub ctx: Arc<Ctx>,
    pub project_id: String,
    pub task_id: String,
    pub workspace: Workspace,
}

impl ToolCtx {
    /// Ejecuta una herramienta. Los errores vuelven al modelo como texto.
    pub async fn run(&mut self, name: &str, input: &Value) -> (String, bool) {
        let s = |k: &str| input[k].as_str().unwrap_or("");
        let n = |k: &str| input[k].as_i64().unwrap_or(0);
        let r = match name {
            "list_files" => self
                .workspace
                .list(s("path"), input["recursive"].as_bool().unwrap_or(false)),
            "read_file" => self
                .workspace
                .read(s("path"), n("start_line"), n("end_line")),
            "search_code" => self.workspace.search(s("pattern"), s("path_prefix")),
            "write_file" => self.workspace.write(s("path"), s("content")),
            "edit_file" => self.workspace.edit(s("path"), s("old_text"), s("new_text")),
            "delete_file" => self.workspace.delete(s("path")),
            "find_symbols" => {
                return self.find_symbols(s("query")).await;
            }
            "run_checks" => {
                let report = self.checks().await;
                return (report.render(), !report.passed);
            }
            other => Err(tools::ToolError(format!(
                "herramienta desconocida: {other}"
            ))),
        };
        match r {
            Ok(text) => (text, false),
            Err(e) => (e.0, true),
        }
    }

    async fn find_symbols(&self, query: &str) -> (String, bool) {
        let r = self
            .ctx
            .memory
            .graph
            .clone()
            .find_symbols(FindSymbolsRequest {
                project_id: self.project_id.clone(),
                query: query.to_owned(),
                limit: 30,
            })
            .await;
        match r {
            Ok(r) => {
                let hits = r.into_inner().hits;
                if hits.is_empty() {
                    return ("Sin resultados en el grafo.".into(), false);
                }
                let lines: Vec<String> = hits
                    .iter()
                    .map(|h| {
                        let by = if h.imported_by.is_empty() {
                            String::new()
                        } else {
                            format!(" (importado por: {})", h.imported_by.join(", "))
                        };
                        format!("{} {} — {}:{}{by}", h.kind, h.name, h.path, h.line)
                    })
                    .collect();
                (lines.join("\n"), false)
            }
            Err(s) => (
                format!("no se pudo buscar en el grafo: {}", s.message()),
                true,
            ),
        }
    }

    pub async fn checks(&self) -> CheckReport {
        let changed = self.workspace.changed();
        self.ctx
            .sandbox
            .check(CheckRequest {
                project_id: &self.project_id,
                task_id: &self.task_id,
                worktree: self.workspace.root(),
                changed: &changed,
            })
            .await
    }

    /// Las comprobaciones del módulo tal como está, antes de cambiar nada.
    pub async fn baseline(&self, module_dir: &str) -> CheckReport {
        // Cualquier ruta dentro del módulo lleva a su manifiesto.
        let probe = if module_dir.is_empty() {
            "_".to_owned()
        } else {
            format!("{module_dir}/_")
        };
        self.ctx
            .sandbox
            .check(CheckRequest {
                project_id: &self.project_id,
                task_id: &self.task_id,
                worktree: self.workspace.root(),
                changed: &[probe],
            })
            .await
    }
}

/// Añade texto al último mensaje del usuario o abre uno nuevo (la
/// conversación alterna usuario y asistente).
pub fn push_user_text(conversation: &mut Vec<Message>, text: String) {
    match conversation.last_mut() {
        Some(m) if m.role == Role::User => m.content.push(Block::Text(text)),
        _ => conversation.push(Message::user_text(text)),
    }
}

/// «Herramientas: run_checks 45,2 s, read_file ×2 0,0 s (1 con error)».
fn tools_message(timed: &[Value]) -> String {
    let mut parts: Vec<(String, usize, u64)> = Vec::new();
    for t in timed {
        let name = t["name"].as_str().unwrap_or_default().to_owned();
        let ms = t["ms"].as_u64().unwrap_or(0);
        match parts.iter_mut().find(|(n, _, _)| *n == name) {
            Some((_, c, total)) => {
                *c += 1;
                *total += ms;
            }
            None => parts.push((name, 1, ms)),
        }
    }
    let errors = timed.iter().filter(|t| t["error"] == true).count();
    let mut s = format!(
        "Herramientas: {}",
        parts
            .iter()
            .map(|(n, c, ms)| {
                let secs = format!("{:.1} s", *ms as f64 / 1000.0).replace('.', ",");
                if *c > 1 {
                    format!("{n} ×{c} {secs}")
                } else {
                    format!("{n} {secs}")
                }
            })
            .collect::<Vec<_>>()
            .join(", ")
    );
    if errors > 0 {
        s.push_str(&format!(" ({errors} con error)"));
    }
    s
}

/// Un intento del programador: el bucle de herramientas hasta que termina o
/// agota sus turnos. La conversación sigue entre intentos (el historial solo
/// crece).
pub async fn program(
    caller: &mut Caller,
    choice: &Choice,
    conversation: &mut Vec<Message>,
    tools_ctx: &mut ToolCtx,
    max_turns: u32,
    deadline: tokio::time::Instant,
    cancelled: &std::sync::atomic::AtomicBool,
) -> Result<Attempt, CallError> {
    let defs = tools::definitions();
    let mut turns = 0;
    loop {
        if cancelled.load(std::sync::atomic::Ordering::SeqCst) {
            return Ok(Attempt::Cancelled);
        }
        if tokio::time::Instant::now() >= deadline {
            return Ok(Attempt::Blocked("se agotó el tiempo de la tarea".into()));
        }
        let mut req = Request::new(&choice.model, PROGRAMMER_SYSTEM);
        req.messages = conversation.clone();
        req.tools = defs.clone();
        req.max_tokens = 32_000;
        req.effort = Some(Effort::High);
        let resp = match caller.call(choice, req).await {
            Err(CallError::Limit(reason)) => return Ok(Attempt::Blocked(reason)),
            r => r?,
        };
        match &resp.stop_reason {
            StopReason::Refusal { category } => {
                // No se ejecuta nada de un turno rechazado ni se añade al historial.
                return Ok(Attempt::Blocked(format!(
                    "el modelo rechazó continuar ({})",
                    category.clone().unwrap_or_else(|| "sin categoría".into())
                )));
            }
            StopReason::PauseTurn => {
                conversation.push(resp.message.clone());
                continue;
            }
            StopReason::MaxTokens => {
                conversation.push(resp.message.clone());
                // Una llamada cortada puede traer argumentos incompletos: no se ejecuta.
                let results: Vec<Block> = resp
                    .tool_uses()
                    .iter()
                    .map(|(id, _, _)| Block::ToolResult {
                        tool_use_id: id.to_string(),
                        content: "La respuesta se cortó antes de terminar esta llamada. Repítela en partes más pequeñas.".into(),
                        is_error: true,
                    })
                    .collect();
                if results.is_empty() {
                    push_user_text(
                        conversation,
                        "Tu respuesta se cortó. Sigue en pasos más pequeños.".into(),
                    );
                } else {
                    conversation.push(Message::tool_results(results));
                }
            }
            StopReason::ToolUse => {
                conversation.push(resp.message.clone());
                let mut results = Vec::new();
                // Cuánto tarda cada herramienta (se anota para medir).
                let mut timed = Vec::new();
                for (id, name, input) in resp.tool_uses() {
                    let began = std::time::Instant::now();
                    let (content, is_error) = tools_ctx.run(name, input).await;
                    timed.push(json!({
                        "name": name,
                        "ms": began.elapsed().as_millis() as u64,
                        "result_chars": content.chars().count(),
                        "error": is_error,
                    }));
                    results.push(Block::ToolResult {
                        tool_use_id: id.to_owned(),
                        content,
                        is_error,
                    });
                }
                conversation.push(Message::tool_results(results));
                caller
                    .note(
                        "task.tools",
                        tools_message(&timed),
                        json!({ "tools": timed }),
                    )
                    .await;
                turns += 1;
                if turns >= max_turns {
                    return Ok(Attempt::Blocked(format!(
                        "agotó los {max_turns} turnos de herramientas del intento"
                    )));
                }
            }
            StopReason::EndTurn | StopReason::Other(_) => {
                conversation.push(resp.message.clone());
                return Ok(Attempt::Done(resp.text()));
            }
        }
    }
}

// --- Verificador ------------------------------------------------------------------

pub const REVIEWER_SYSTEM: &str = "Eres el revisor de código de una fábrica de software. \
Recibes una tarea, sus criterios de aceptación, el resultado de las comprobaciones automáticas \
y el diff. Apruebas solo si se cumplen todos los criterios y no ves errores, regresiones, \
problemas de seguridad ni código sin terminar. Si rechazas, cada problema debe decir dónde está \
y qué hay que cambiar, para que el programador lo pueda corregir sin adivinar. No pidas \
mejoras de estilo que la tarea no pide.";

#[derive(Deserialize, Debug, PartialEq)]
pub struct Review {
    pub approved: bool,
    pub issues: Vec<String>,
    pub summary: String,
}

pub fn review_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "approved": {"type": "boolean"},
            "issues": {"type": "array", "items": {"type": "string"}},
            "summary": {"type": "string"}
        },
        "required": ["approved", "issues", "summary"],
        "additionalProperties": false
    })
}

pub async fn review(
    caller: &mut Caller,
    choice: &Choice,
    brief: &str,
    checks: &CheckReport,
    diff: &str,
) -> Result<Review, CallError> {
    let mut req = Request::new(&choice.model, REVIEWER_SYSTEM);
    req.messages.push(Message::user_text(format!(
        "{brief}\n\n<comprobaciones>\n{}</comprobaciones>\n\n<diff>\n{diff}\n</diff>",
        checks.render()
    )));
    req.max_tokens = 16_000;
    req.effort = Some(Effort::Medium);
    req.json_schema = Some(review_schema());
    let resp = caller.call(choice, req).await?;
    if let StopReason::Refusal { category } = resp.stop_reason {
        return Err(CallError::Limit(format!(
            "el modelo rechazó revisar ({})",
            category.unwrap_or_else(|| "sin categoría".into())
        )));
    }
    serde_json::from_str(&resp.text())
        .map_err(|e| CallError::Other(anyhow::anyhow!("revisión no válida: {e}")))
}

pub const UNCHANGED_SYSTEM: &str = "Eres el revisor de código de una fábrica de software. \
El programador no ha cambiado ningún fichero y dice por qué. Recibes la tarea, sus criterios de \
aceptación, el resultado de las comprobaciones automáticas sobre el código actual y los ficheros \
de la tarea tal como están. Apruebas solo si esos ficheros ya cumplen todos los criterios, es \
decir, si la tarea ya estaba hecha y no falta nada por escribir. Un criterio que pide no tocar \
algo se cumple si no hay cambios. Si no puedes comprobar un criterio con lo que recibes, o un \
fichero es un stub o está sin terminar y la tarea pedía implementarlo, rechaza y di en cada \
problema qué falta y dónde.";

/// Sin diff: ¿la tarea ya estaba hecha en el código tal como está?
pub async fn review_unchanged(
    caller: &mut Caller,
    choice: &Choice,
    brief: &str,
    checks: &CheckReport,
    summary: &str,
    files: &str,
) -> Result<Review, CallError> {
    let mut req = Request::new(&choice.model, UNCHANGED_SYSTEM);
    req.messages.push(Message::user_text(format!(
        "{brief}\n\n<comprobaciones>\n{}</comprobaciones>\n\n<programador>\n{summary}\n\
         </programador>\n\n<ficheros>\n{files}</ficheros>",
        checks.render()
    )));
    req.max_tokens = 16_000;
    req.effort = Some(Effort::Medium);
    req.json_schema = Some(review_schema());
    let resp = caller.call(choice, req).await?;
    if let StopReason::Refusal { category } = resp.stop_reason {
        return Err(CallError::Limit(format!(
            "el modelo rechazó revisar ({})",
            category.unwrap_or_else(|| "sin categoría".into())
        )));
    }
    serde_json::from_str(&resp.text())
        .map_err(|e| CallError::Other(anyhow::anyhow!("revisión no válida: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_student_section_only_with_the_student() {
        assert_eq!(planner_system(false), PLANNER_SYSTEM);
        let on = planner_system(true);
        assert!(on.starts_with(PLANNER_SYSTEM));
        assert!(on.contains("una tarea `low` por función"));
    }

    #[test]
    fn split_prompt_lleva_la_tarea_el_motivo_y_la_indicacion() {
        let task = crate::store::TaskRow {
            id: uuid::Uuid::nil(),
            plan_id: uuid::Uuid::nil(),
            project_id: uuid::Uuid::nil(),
            seq: 1,
            title: "Base de seguridad".into(),
            description: "Política y hash".into(),
            files: vec!["auth/src/hash.rs".into()],
            acceptance: vec!["r_001_hash".into()],
            complexity: "medium".into(),
            depends_on: vec![],
            status: "blocked".into(),
            status_reason: String::new(),
            cycles: 3,
            max_cycles: 0,
            profile: String::new(),
            model: String::new(),
            cost_micros: 0,
            tokens_read: 0,
            tokens_written: 0,
            times: Default::default(),
            extra_budget_micros: 0,
            commit: String::new(),
            changed_paths: vec![],
            cancel_requested: false,
            split_requested: true,
            split_hint: String::new(),
            split_from: None,
            student_tried: false,
            profile_override: String::new(),
            student_review: None,
            started_at: None,
            finished_at: None,
        };
        let p = split_prompt(
            "auth",
            &task,
            &[],
            &[("auth/src/hash.rs".into(), "pub fn hash() {}".into())],
            "agotó los ciclos",
            "separa el hash",
        );
        assert!(p.contains("Título: Base de seguridad"));
        assert!(p.contains("- auth/src/hash.rs"));
        assert!(p.contains("- r_001_hash"));
        assert!(p.contains("<motivo>\nagotó los ciclos"));
        assert!(p.contains("<indicacion>\nsepara el hash"));
        assert!(p.contains("<fichero ruta=\"auth/src/hash.rs\">\npub fn hash() {}"));
        let sin = split_prompt("auth", &task, &[], &[], "", " ");
        assert!(!sin.contains("<motivo>") && !sin.contains("<indicacion>"));
        assert!(!sin.contains("<contenido_actual>"));
    }

    #[test]
    fn la_base_rota_dice_que_arreglarla_es_parte_de_la_tarea() {
        use crate::sandbox::{Ecosystem, ModuleCheck, StepResult};
        let base = CheckReport {
            passed: false,
            modules: vec![ModuleCheck {
                dir: "auth".into(),
                ecosystem: Ecosystem::Rust,
                steps: vec![StepResult {
                    name: "build".into(),
                    ok: false,
                    output: "error[E0609]: no field `session` on type `&AppState`".into(),
                }],
            }],
            ..Default::default()
        };
        let note = broken_base("auth", &base);
        assert!(note.starts_with("<base_rota>") && note.ends_with("</base_rota>"));
        assert!(note.contains("auth/"));
        assert!(note.contains("no field `session`"));
        assert!(note.contains("El revisor acepta esos arreglos"));
    }

    #[test]
    fn con_la_base_rota_el_plan_empieza_por_arreglarla() {
        use crate::sandbox::{Ecosystem, ModuleCheck, StepResult};
        let base = CheckReport {
            passed: false,
            modules: vec![ModuleCheck {
                dir: "auth".into(),
                ecosystem: Ecosystem::Rust,
                steps: vec![StepResult {
                    name: "build".into(),
                    ok: false,
                    output: "error[E0609]: no field `session` on type `&AppState`\n  \
                             --> src/security/authz.rs:82:30\n\
                             error[E0609]: no field `user`\n  --> src/ops/delete_user.rs:51:30\n\
                             error[E0609]: otra\n  --> src/security/authz.rs:96:30\n\
                             error: en lo generado\n  --> src/generated/flows.rs:1:1\n\
                             error: de una dependencia\n  --> /usr/local/cargo/registry/x.rs:1:1"
                        .into(),
                }],
            }],
            ..Default::default()
        };
        let repair = base_repair_task("auth", &base);
        assert_eq!(
            repair.files,
            ["auth/src/security/authz.rs", "auth/src/ops/delete_user.rs"],
            "lo escrito a mano, sin repetir; ni lo generado ni las dependencias"
        );
        assert!(repair.description.contains("no field `session`"));
        assert!(broken_base_for_planner(&base).contains("no la incluyas en el plan"));
        assert_eq!(
            generated_is_broken("auth", &base),
            None,
            "hay errores en lo escrito a mano: eso sí lo arregla una tarea"
        );

        let t = |seq: i32, deps: &[i32]| NewTask {
            seq,
            title: format!("t{seq}"),
            description: String::new(),
            files: Vec::new(),
            acceptance: Vec::new(),
            complexity: "low".into(),
            depends_on: deps.to_vec(),
        };
        let tasks = with_repair_first(repair, vec![t(1, &[]), t(2, &[1]), t(3, &[])]);
        let shape: Vec<(i32, &str, Vec<i32>)> = tasks
            .iter()
            .map(|t| (t.seq, t.title.as_str(), t.depends_on.clone()))
            .collect();
        assert_eq!(shape[0].0, 1);
        assert!(shape[0].2.is_empty());
        assert_eq!(
            &shape[1..],
            [(2, "t1", vec![1]), (3, "t2", vec![2]), (4, "t3", vec![1])]
        );
    }

    /// Lo que pasó en invoice: los errores están en el .proto o en
    /// src/generated/ (los avisos de otros ficheros no cuentan).
    #[test]
    fn broken_generated_code_is_not_a_task() {
        use crate::sandbox::{ModuleCheck, StepResult};
        let report = |output: &str| CheckReport {
            passed: false,
            modules: vec![ModuleCheck {
                dir: "invoice".into(),
                ecosystem: crate::sandbox::Ecosystem::Rust,
                steps: vec![StepResult {
                    name: "build".into(),
                    ok: false,
                    output: output.into(),
                }],
            }],
            ..Default::default()
        };
        let types = report(
            "warning: unused variable\n  --> src/ops/a.rs:1:1\n\
             error[E0308]: mismatched types\n    --> src/generated/flows.rs:2403:20\n\
             error[E0308]: mismatched types\n    --> src/generated/rules.rs:3430:42\n\
             error: could not compile `invoice` (lib) due to 5 previous errors",
        );
        let why = generated_is_broken("invoice", &types).expect("solo falla lo generado");
        assert!(
            why.contains("invoice/src/generated/flows.rs, invoice/src/generated/rules.rs"),
            "{why}"
        );
        let protoc = report(
            "error: failed to run custom build command for `invoice v0.1.0 (/work/invoice)`\n  \
             Error: Custom { kind: Other, error: \"protoc failed: proto/invoice.proto:1220:24: x\" }",
        );
        assert!(generated_is_broken("invoice", &protoc).is_some());
        let mixed = report(
            "error[E0308]: x\n  --> src/generated/flows.rs:1:1\n\
             error[E0425]: y\n  --> src/ops/a.rs:2:2",
        );
        assert_eq!(generated_is_broken("invoice", &mixed), None);
        assert_eq!(generated_is_broken("invoice", &report("killed")), None);
    }

    #[test]
    fn tools_message_agrupa_y_suma_tiempos() {
        let timed = [
            json!({"name": "read_file", "ms": 10, "error": false}),
            json!({"name": "run_checks", "ms": 45_200, "error": true}),
            json!({"name": "read_file", "ms": 30, "error": false}),
        ];
        assert_eq!(
            tools_message(&timed),
            "Herramientas: read_file ×2 0,0 s, run_checks 45,2 s (1 con error)"
        );
    }

    #[test]
    fn check_split_pide_entre_2_y_6_subtareas() {
        let t = |seq| NewTask {
            seq,
            title: "t".into(),
            description: String::new(),
            files: vec!["m/a.rs".into()],
            acceptance: vec![],
            complexity: "low".into(),
            depends_on: vec![],
        };
        assert!(check_split(&[t(1)]).is_err());
        assert!(check_split(&[t(1), t(2)]).is_ok());
        assert!(check_split(&(1..=7).map(t).collect::<Vec<_>>()).is_err());
    }

    #[test]
    fn change_prompt_lleva_el_cambio_y_los_ficheros() {
        let p = change_prompt(
            "tienda",
            "  Añade notas  ",
            &["tienda/src/a.rs".into()],
            "<stack>\nservice\n</stack>\n\n",
        );
        assert!(p.contains("Carpeta del módulo: tienda/"));
        assert!(p.contains("<cambio>\nAñade notas\n</cambio>"));
        assert!(p.contains("tienda/src/a.rs"));
        assert!(p.contains("<stack>"));
        assert!(!p.contains("<plan>"));
    }

    #[test]
    fn tasks_stay_in_the_module() {
        let task = |seq: i32, files: &[&str]| NewTask {
            seq,
            title: "t".into(),
            description: String::new(),
            files: files.iter().map(|f| (*f).to_owned()).collect(),
            acceptance: Vec::new(),
            complexity: "low".into(),
            depends_on: Vec::new(),
        };
        let ok = [task(1, &["web/src/a.ts"]), task(2, &["web/package.json"])];
        assert!(check_module_files(&ok, "web").is_ok());
        let bad = [
            task(1, &["web/a.ts"]),
            task(2, &["web/b.ts", "legacy/app/b.ts"]),
        ];
        let e = check_module_files(&bad, "web").unwrap_err();
        assert!(e.contains("la tarea 2 toca legacy/app/b.ts"), "{e}");
        assert!(check_module_files(&[task(1, &["webx/a.ts"])], "web").is_err());
        // Planes anteriores a los módulos: sin límite.
        assert!(check_module_files(&bad, "").is_ok());
    }

    #[test]
    fn parses_and_validates_plans() {
        let ok = json!({"tasks": [
            {"title": "Actualizar fastify", "description": "x", "files": ["legacy/package.json"],
             "acceptance_criteria": ["fastify >= 5.12.2"], "complexity": "low", "depends_on": []},
            {"title": "Ajustar rutas", "description": "y", "files": ["./legacy/src/a.ts"],
             "acceptance_criteria": [" ", "tests pasan"], "complexity": "medium", "depends_on": [1, 1]}
        ]});
        let t = parse_plan(&ok.to_string()).unwrap();
        assert_eq!(t.len(), 2);
        assert_eq!(t[1].files, ["legacy/src/a.ts"]);
        assert_eq!(t[1].depends_on, [1]);
        assert_eq!(t[1].acceptance, ["tests pasan"]);

        let bad = |tasks: Value| parse_plan(&json!({"tasks": tasks}).to_string()).unwrap_err();
        assert!(bad(json!([])).contains("ninguna"));
        assert!(
            bad(json!([{"title": "a", "description": "", "files": ["../x"],
            "acceptance_criteria": [], "complexity": "low", "depends_on": []}]))
            .contains("ruta")
        );
        assert!(
            bad(json!([{"title": "a", "description": "", "files": ["x"],
            "acceptance_criteria": [], "complexity": "low", "depends_on": [1]}]))
            .contains("anterior")
        );
        // Una tarea vacía (sin ficheros) no es una tarea.
        assert!(
            bad(json!([{"title": "x", "description": "x", "files": [],
            "acceptance_criteria": [], "complexity": "medium", "depends_on": []}]))
            .contains("ficheros")
        );
        assert!(parse_plan("no es json").is_err());
    }

    #[test]
    fn user_text_alternates() {
        let mut c = vec![Message::user_text("a")];
        push_user_text(&mut c, "b".into());
        assert_eq!(c.len(), 1);
        c.push(Message {
            role: Role::Assistant,
            content: vec![],
        });
        push_user_text(&mut c, "c".into());
        assert_eq!(c.len(), 3);
    }
}
