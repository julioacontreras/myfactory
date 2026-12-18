//! Patch Student (docs/patch-student.md): el Student rellena una función de
//! `src/ops/<op>.rs` y este crate valida su respuesta y la mete en el
//! fichero. El resto del fichero queda byte a byte: el Student no lo puede
//! tocar.
//!
//! Lo usan la ejecución y la evaluación (`myfactory-code`) y el dataset
//! (`myfactory-distill`), para que entrenar y pedir partan de la misma
//! entrada y la misma salida.
//!
//! Corta por texto con las posiciones de `syn` (sin reformatear), así que
//! cada fichero se parsea y se corta en la misma llamada.

use std::collections::{BTreeSet, HashMap, VecDeque};
use std::ops::Range;

use proc_macro2::{LineColumn, Span, TokenStream, TokenTree};
use quote::ToTokens;
use syn::spanned::Spanned;
use syn::{File, Item, ItemFn, UseTree};

/// Instrucciones fijas del Patch Student (iguales al entrenar y al pedir).
pub const SYSTEM_FN: &str = "Eres el programador de operaciones de MyFactory. Completas en \
Rust (edición 2024) una sola función de `src/ops/<operación>.rs`: la de «Función a \
implementar», que ahora devuelve `OpError::NotImplemented`. Los tipos, las reglas y decisiones \
compiladas, los errores y los repositorios ya están en `crate::generated`: usa solo los campos, \
métodos y tipos que aparecen en el contexto, no inventes otros. Llama a las reglas y decisiones \
generadas en vez de reimplementarlas, devuelve los errores de negocio con \
`BusinessError::X.into()` y usa `tracing` para los logs. Responde solo con Rust: las líneas \
`use` que falten, la función completa con su firma tal cual y, si hacen falta, funciones \
auxiliares privadas nuevas. No repitas el resto del fichero, no escribas tests ni explicaciones.";

/// Tope de la sección de tipos de la entrada.
pub const MAX_TYPES_CHARS: usize = 6_000;

/// Lo que se mete en el fichero: los `use` que faltan, el cuerpo de la
/// función objetivo y las auxiliares nuevas.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Fragment {
    pub target: String,
    pub uses: Vec<String>,
    /// El bloque `{ … }` de la función objetivo.
    pub body: String,
    pub helpers: Vec<String>,
    /// Funciones de la respuesta que ya existen en el fichero: no se tocan.
    pub ignored: Vec<String>,
}

// --- Texto y posiciones -----------------------------------------------------

/// Un fichero con sus posiciones: de línea y columna (de `syn`) a bytes.
struct Src<'a> {
    text: &'a str,
    lines: Vec<usize>,
}

impl<'a> Src<'a> {
    fn new(text: &'a str) -> Self {
        let mut lines = vec![0];
        lines.extend(text.match_indices('\n').map(|(i, _)| i + 1));
        Self { text, lines }
    }

    fn offset(&self, lc: LineColumn) -> usize {
        let Some(&start) = self.lines.get(lc.line.saturating_sub(1)) else {
            return self.text.len();
        };
        self.text[start..]
            .char_indices()
            .nth(lc.column)
            .map_or(self.text.len(), |(i, _)| start + i)
    }

    fn range(&self, span: Span) -> Range<usize> {
        self.offset(span.start())..self.offset(span.end())
    }

    fn slice(&self, r: Range<usize>) -> &'a str {
        &self.text[r]
    }
}

fn parse(text: &str, what: &str) -> Result<File, String> {
    syn::parse_file(text).map_err(|e| {
        let at = e.span().start();
        format!("{what} no es Rust válido (línea {}): {e}", at.line)
    })
}

fn item_range(src: &Src, item: &impl Spanned) -> Range<usize> {
    src.range(item.span())
}

fn block_range(src: &Src, f: &ItemFn) -> Range<usize> {
    let b = &f.block.brace_token.span;
    src.offset(b.open().start())..src.offset(b.close().end())
}

/// Desde la visibilidad (o la firma), sin la doc ni los atributos.
fn sig_start(src: &Src, f: &ItemFn) -> usize {
    match f.vis {
        syn::Visibility::Inherited => src.offset(f.sig.span().start()),
        _ => src.offset(f.vis.span().start()),
    }
}

/// Aplica ediciones por rangos de bytes que no se solapan.
fn edit(text: &str, mut edits: Vec<(Range<usize>, String)>) -> String {
    edits.sort_by_key(|(r, _)| std::cmp::Reverse(r.start));
    let mut out = text.to_owned();
    for (r, with) in edits {
        out.replace_range(r, &with);
    }
    out
}

/// Amplía un rango para que se lleve los saltos de línea que le siguen
/// (hasta dos: la línea en blanco entre items).
fn with_newlines(text: &str, r: Range<usize>) -> Range<usize> {
    let extra = text[r.end..]
        .bytes()
        .take(2)
        .take_while(|b| *b == b'\n')
        .count();
    r.start..r.end + extra
}

// --- Lo que hay en un fichero -----------------------------------------------

fn idents_into(ts: TokenStream, out: &mut BTreeSet<String>) {
    for t in ts {
        match t {
            TokenTree::Ident(i) => {
                out.insert(i.to_string());
            }
            TokenTree::Group(g) => idents_into(g.stream(), out),
            _ => {}
        }
    }
}

fn idents(t: &impl ToTokens) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    idents_into(t.to_token_stream(), &mut out);
    out
}

fn fns(file: &File) -> impl Iterator<Item = &ItemFn> {
    file.items.iter().filter_map(|i| match i {
        Item::Fn(f) => Some(f),
        _ => None,
    })
}

fn find_fn<'f>(file: &'f File, name: &str) -> Option<&'f ItemFn> {
    fns(file).find(|f| f.sig.ident == name)
}

/// Lo que deja una función sin implementar: `OpError::NotImplemented` (las
/// de un flujo y las de una api) o `Status::unimplemented` (las de un
/// `service` sin flujo).
const STUB_MARKS: [&str; 2] = ["NotImplemented", "unimplemented"];

fn is_stub(f: &ItemFn) -> bool {
    let body = idents(&f.block);
    STUB_MARKS.iter().any(|m| body.contains(*m))
}

/// Cuántas marcas de función sin implementar hay en un texto.
pub fn stub_marks(text: &str) -> usize {
    STUB_MARKS.iter().map(|m| text.matches(m).count()).sum()
}

fn is_test_mod(item: &Item) -> bool {
    match item {
        Item::Mod(m) => m
            .attrs
            .iter()
            .any(|a| a.path().is_ident("cfg") && a.to_token_stream().to_string().contains("test")),
        _ => false,
    }
}

fn norm(t: &impl ToTokens) -> String {
    t.to_token_stream().to_string()
}

/// Los nombres que trae un `use` (`*` si es glob).
fn use_leaves(tree: &UseTree, parent: &str, out: &mut Vec<String>) {
    match tree {
        UseTree::Path(p) => use_leaves(&p.tree, &p.ident.to_string(), out),
        UseTree::Name(n) if n.ident == "self" => out.push(parent.to_owned()),
        UseTree::Name(n) => out.push(n.ident.to_string()),
        UseTree::Rename(r) => out.push(r.rename.to_string()),
        UseTree::Glob(_) => out.push("*".to_owned()),
        UseTree::Group(g) => g.items.iter().for_each(|t| use_leaves(t, parent, out)),
    }
}

fn leaves(u: &syn::ItemUse) -> Vec<String> {
    let mut out = Vec::new();
    use_leaves(&u.tree, "", &mut out);
    out
}

fn uses(file: &File) -> impl Iterator<Item = &syn::ItemUse> {
    file.items.iter().filter_map(|i| match i {
        Item::Use(u) => Some(u),
        _ => None,
    })
}

/// Las funciones de un fichero que siguen con `NotImplemented`.
pub fn stubs(file: &str) -> Result<Vec<String>, String> {
    let f = parse(file, "el fichero")?;
    Ok(fns(&f)
        .filter(|f| is_stub(f))
        .map(|f| f.sig.ident.to_string())
        .collect())
}

/// Las funciones que el Teacher implementó: stub en `stub`, ya no en
/// `teacher`.
pub fn targets(stub: &str, teacher: &str) -> Result<Vec<String>, String> {
    let s = parse(stub, "el stub")?;
    let t = parse(teacher, "el fichero del Teacher")?;
    Ok(fns(&s)
        .filter(|f| is_stub(f))
        .filter_map(|f| find_fn(&t, &f.sig.ident.to_string()))
        .filter(|f| !is_stub(f))
        .map(|f| f.sig.ident.to_string())
        .collect())
}

/// El fichero de una respuesta del modelo: el bloque ``` más largo si los
/// hay (aunque el último no se cierre); si no, todo.
pub fn answer_text(answer: &str) -> String {
    if !answer.contains("```") {
        return answer.trim().to_owned();
    }
    let mut best = "";
    let mut rest = answer;
    while let Some(open) = rest.find("```") {
        let after = &rest[open + 3..];
        let body_start = after.find('\n').map_or(after.len(), |i| i + 1);
        let body = &after[body_start..];
        let (block, next) = match body.find("```") {
            Some(close) => (&body[..close], &body[close + 3..]),
            None => (body, ""),
        };
        if block.len() > best.len() {
            best = block;
        }
        rest = next;
    }
    best.trim().to_owned()
}

// --- Validar y aplicar ------------------------------------------------------

/// Valida la respuesta del Student para `target` contra el fichero actual.
pub fn validate(answer: &str, current: &str, target: &str) -> Result<Fragment, String> {
    let text = answer_text(answer);
    if text.is_empty() {
        return Err("la respuesta está vacía".into());
    }
    let src = Src::new(&text);
    let file = parse(&text, "la respuesta")?;
    let cur = parse(current, "el fichero actual")?;
    if find_fn(&cur, target).is_none() {
        return Err(format!("el fichero no tiene la función `{target}`"));
    }
    let existing: BTreeSet<String> = fns(&cur).map(|f| f.sig.ident.to_string()).collect();
    let have: BTreeSet<String> = uses(&cur).map(norm).collect();
    let mut out = Fragment {
        target: target.to_owned(),
        ..Default::default()
    };
    let mut found = false;
    for item in &file.items {
        match item {
            Item::Use(u) => {
                if !have.contains(&norm(u))
                    && !out.uses.iter().any(|x| x == src.slice(item_range(&src, u)))
                {
                    out.uses.push(src.slice(item_range(&src, u)).to_owned());
                }
            }
            Item::Fn(f) if f.sig.ident == target && !found => {
                let body = idents(&f.block);
                for bad in ["NotImplemented", "todo", "unimplemented"] {
                    if body.contains(bad) {
                        return Err(format!(
                            "`{target}` sigue sin implementar (usa `{bad}`): escribe su cuerpo"
                        ));
                    }
                }
                out.body = src.slice(block_range(&src, f)).to_owned();
                found = true;
            }
            Item::Fn(f) => {
                let name = f.sig.ident.to_string();
                if existing.contains(&name) || name == target {
                    out.ignored.push(name);
                } else {
                    out.helpers.push(src.slice(item_range(&src, f)).to_owned());
                }
            }
            other => {
                return Err(format!(
                    "solo se admiten líneas `use` y funciones; sobra: {}",
                    first_line(src.slice(item_range(&src, other)))
                ));
            }
        }
    }
    if !found {
        return Err(format!(
            "falta la función `{target}`: responde con ella completa, con su firma"
        ));
    }
    Ok(out)
}

fn first_line(s: &str) -> &str {
    s.lines().next().unwrap_or("")
}

/// Mete el fragmento en el fichero actual: el cuerpo de la función, los
/// `use` que faltan y las auxiliares. Nada más cambia.
pub fn apply(current: &str, frag: &Fragment) -> Result<String, String> {
    let src = Src::new(current);
    let file = parse(current, "el fichero actual")?;
    let f = find_fn(&file, &frag.target)
        .ok_or_else(|| format!("el fichero no tiene la función `{}`", frag.target))?;
    let mut edits = vec![(block_range(&src, f), frag.body.clone())];
    if !frag.helpers.is_empty() {
        let helpers = frag.helpers.join("\n\n");
        match file.items.iter().find(|i| is_test_mod(i)) {
            Some(m) => {
                let at = item_range(&src, m).start;
                edits.push((at..at, format!("{helpers}\n\n")));
            }
            None => {
                let end = current.len();
                let sep = if current.ends_with('\n') {
                    "\n"
                } else {
                    "\n\n"
                };
                edits.push((end..end, format!("{sep}{helpers}\n")));
            }
        }
    }
    if !frag.uses.is_empty() {
        let lines = frag.uses.join("\n");
        match uses(&file).last() {
            Some(u) => {
                let at = item_range(&src, u).end;
                edits.push((at..at, format!("\n{lines}")));
            }
            None => {
                let at = file.attrs.last().map_or(0, |a| item_range(&src, a).end);
                let text = if at == 0 {
                    format!("{lines}\n\n")
                } else {
                    format!("\n\n{lines}")
                };
                edits.push((at..at, text));
            }
        }
    }
    let out = edit(current, edits);
    parse(&out, "el fichero con la función")?;
    Ok(out)
}

// --- Dataset ----------------------------------------------------------------

/// Un ejemplo derivado: el fichero tal como lo vería el Student y lo que
/// tendría que responder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Derived {
    pub target: String,
    pub current: String,
    pub answer: String,
}

fn closure(start: &BTreeSet<String>, pool: &HashMap<String, BTreeSet<String>>) -> BTreeSet<String> {
    let mut seen = BTreeSet::new();
    let mut queue: VecDeque<String> = start.iter().cloned().collect();
    while let Some(id) = queue.pop_front() {
        if let Some(refs) = pool.get(&id)
            && seen.insert(id.clone())
        {
            queue.extend(refs.iter().cloned());
        }
    }
    seen
}

/// Deriva el ejemplo de una función del Teacher. `stub` es el fichero
/// generado (el de antes) y `teacher` el que escribió.
///
/// El fichero actual es el del Teacher con esa función devuelta a su stub y
/// sin lo que solo ella usa (sus auxiliares y sus `use` nuevos): eso es lo
/// que tiene que responder.
pub fn derive(stub: &str, teacher: &str, target: &str) -> Result<Derived, String> {
    let s_file = parse(stub, "el stub")?;
    let t_src = Src::new(teacher);
    let t_file = parse(teacher, "el fichero del Teacher")?;
    let s_src = Src::new(stub);
    let s_fn = find_fn(&s_file, target)
        .filter(|f| is_stub(f))
        .ok_or_else(|| format!("`{target}` no es un stub en el fichero generado"))?;
    let t_fn = find_fn(&t_file, target)
        .filter(|f| !is_stub(f))
        .ok_or_else(|| format!("el Teacher no implementó `{target}`"))?;

    // Auxiliares nuevas: funciones del Teacher que el stub no tenía.
    let stub_fns: BTreeSet<String> = fns(&s_file).map(|f| f.sig.ident.to_string()).collect();
    let new_fns: HashMap<String, BTreeSet<String>> = fns(&t_file)
        .filter(|f| !stub_fns.contains(&f.sig.ident.to_string()))
        .map(|f| (f.sig.ident.to_string(), idents(&f.block)))
        .collect();
    let mine = closure(&idents(&t_fn.block), &new_fns);
    let rest_refs: BTreeSet<String> = fns(&t_file)
        .filter(|f| f.sig.ident != target && !new_fns.contains_key(&f.sig.ident.to_string()))
        .flat_map(idents)
        .collect();
    let theirs = closure(&rest_refs, &new_fns);
    let helpers: BTreeSet<String> = mine.difference(&theirs).cloned().collect();

    // Lo que nombra el resto del fichero. Un `use` nuevo que el resto no
    // nombra va a la respuesta: los de traits (`Repository`) no se nombran
    // ni en la función que los usa, solo sus métodos.
    let mut rest_items = BTreeSet::new();
    for item in &t_file.items {
        match item {
            Item::Use(_) => {}
            Item::Fn(f) if f.sig.ident == target => {}
            Item::Fn(f) if helpers.contains(&f.sig.ident.to_string()) => {}
            other => rest_items.extend(idents(other)),
        }
    }
    let stub_uses: BTreeSet<String> = uses(&s_file).map(norm).collect();

    let mut edits = Vec::new();
    let mut answer_uses = Vec::new();
    for u in uses(&t_file) {
        if stub_uses.contains(&norm(u)) {
            continue;
        }
        let names = leaves(u);
        let glob = names.iter().any(|n| n == "*");
        let by_rest = glob || names.iter().any(|n| rest_items.contains(n));
        if by_rest {
            continue;
        }
        answer_uses.push(t_src.slice(item_range(&t_src, u)).to_owned());
        edits.push((with_newlines(teacher, item_range(&t_src, u)), String::new()));
    }
    let mut answer_helpers = Vec::new();
    for f in fns(&t_file) {
        if helpers.contains(&f.sig.ident.to_string()) {
            let r = item_range(&t_src, f);
            answer_helpers.push(t_src.slice(r.clone()).to_owned());
            edits.push((with_newlines(teacher, r), String::new()));
        }
    }
    edits.push((
        block_range(&t_src, t_fn),
        s_src.slice(block_range(&s_src, s_fn)).to_owned(),
    ));
    let current = edit(teacher, edits);

    let mut answer = String::new();
    if !answer_uses.is_empty() {
        answer.push_str(&answer_uses.join("\n"));
        answer.push_str("\n\n");
    }
    answer.push_str(&teacher[sig_start(&t_src, t_fn)..block_range(&t_src, t_fn).end]);
    for h in &answer_helpers {
        answer.push_str("\n\n");
        answer.push_str(h);
    }
    answer.push('\n');

    // Ida y vuelta: aplicar la respuesta al fichero actual da las funciones
    // del Teacher.
    let back = apply(&current, &validate(&answer, &current, target)?)?;
    same_items(&back, teacher)?;
    Ok(Derived {
        target: target.to_owned(),
        current,
        answer,
    })
}

/// Las mismas funciones (con el mismo código) y los mismos `use`.
pub fn same_items(a: &str, b: &str) -> Result<(), String> {
    let a = parse(a, "el primero")?;
    let b = parse(b, "el segundo")?;
    let fns_of = |f: &File| -> BTreeSet<String> {
        fns(f)
            .map(|f| format!("{} {}", norm(&f.sig), norm(&f.block)))
            .collect()
    };
    let uses_of = |f: &File| -> BTreeSet<String> { uses(f).map(norm).collect() };
    if fns_of(&a) != fns_of(&b) {
        return Err("las funciones no coinciden".into());
    }
    if uses_of(&a) != uses_of(&b) {
        return Err("los `use` no coinciden".into());
    }
    Ok(())
}

// --- Cuándo programa el Patch Student --------------------------------------

/// ¿Aparece `name` como palabra entera (no dentro de otro identificador)?
fn names(text: &str, name: &str) -> bool {
    let ident = |c: char| c.is_alphanumeric() || c == '_';
    text.match_indices(name).any(|(i, _)| {
        let before = text[..i].chars().next_back();
        let after = text[i + name.len()..].chars().next();
        !before.is_some_and(ident) && !after.is_some_and(ident)
    })
}

/// ¿Piden los criterios de aceptación tests nuevos? «`cargo test` pasa» no
/// cuenta: eso lo cumple cualquier cambio que no rompa nada.
pub fn asks_for_tests(task: &str) -> bool {
    let Some((_, acceptance)) = task.split_once("Criterios de aceptación:") else {
        return false;
    };
    acceptance
        .lines()
        .map(|l| l.trim().to_lowercase())
        .filter(|l| l.starts_with('-'))
        .any(|l| l.contains("test") && !l.contains("cargo test"))
}

/// La función que rellena el Patch Student en esta tarea, o por qué la
/// tarea no es para él. `input` es la entrada de `build_input` (se mira su
/// `# Tarea`) y `current` el fichero tal como está.
pub fn eligible(input: &str, current: &str) -> Result<String, String> {
    let task = sections(input)
        .into_iter()
        .find(|(h, _)| h.starts_with("Tarea"))
        .map(|(h, b)| format!("{h}\n{b}"))
        .unwrap_or_default();
    if asks_for_tests(&task) {
        return Err("the acceptance criteria ask for tests and the Student does not write them".into());
    }
    let named: Vec<String> = stubs(current)?
        .into_iter()
        .filter(|f| names(&task, f))
        .collect();
    match named.as_slice() {
        [one] => Ok(one.clone()),
        [] => Err("the task does not name any pending function of the file".into()),
        many => Err(format!(
            "the task names several pending functions ({}): the Student fills in one",
            many.join(", ")
        )),
    }
}

// --- La entrada -------------------------------------------------------------

/// Las secciones `# …` de una entrada de `build_input`, en orden.
fn sections(input: &str) -> Vec<(&str, &str)> {
    let mut out = Vec::new();
    let mut starts: Vec<usize> = Vec::new();
    if input.starts_with("# ") {
        starts.push(0);
    }
    starts.extend(input.match_indices("\n# ").map(|(i, _)| i + 1));
    for (k, &s) in starts.iter().enumerate() {
        let end = starts.get(k + 1).copied().unwrap_or(input.len());
        let chunk = &input[s + 2..end];
        let (head, body) = chunk.split_once('\n').unwrap_or((chunk, ""));
        out.push((head.trim(), body.trim_end()));
    }
    out
}

/// El stub que trae la entrada (`# Firma generada`).
pub fn stub_from_input(input: &str) -> Option<String> {
    sections(input)
        .into_iter()
        .find(|(h, _)| h.starts_with("Firma generada"))
        .map(|(_, b)| answer_text(b))
        .filter(|s| !s.is_empty())
}

fn pascal_words(text: &str) -> BTreeSet<String> {
    text.split(|c: char| !c.is_alphanumeric() && c != '_')
        .filter(|w| w.chars().next().is_some_and(char::is_uppercase))
        .map(str::to_owned)
        .collect()
}

/// Los nombres que menciona un texto, también los de error en
/// `SCREAMING_SNAKE` (`BANK_ACCOUNT_NOT_FOUND` → `BankAccountNotFound`).
fn mentioned(text: &str) -> BTreeSet<String> {
    let mut out = pascal_words(text);
    for w in out.clone() {
        if w.contains('_') && !w.chars().any(char::is_lowercase) {
            let pascal: String = w
                .split('_')
                .filter(|p| !p.is_empty())
                .map(|p| {
                    let mut c = p.chars();
                    c.next().map_or(String::new(), |f| {
                        f.to_uppercase()
                            .chain(c.flat_map(char::to_lowercase))
                            .collect()
                    })
                })
                .collect();
            out.insert(pascal);
        }
    }
    out
}

/// Variantes por encima de las que un enum se recorta a las mencionadas.
const BIG_ENUM: usize = 20;

/// El texto de un item de tipos. Un enum grande (`BusinessError` tiene las
/// de todo el módulo) se queda con las variantes que se mencionan.
fn type_text(src: &Src, item: &Item, mentioned: &BTreeSet<String>) -> String {
    let full = src.slice(item_range(src, item));
    let Item::Enum(e) = item else {
        return full.to_owned();
    };
    if e.variants.len() <= BIG_ENUM {
        return full.to_owned();
    }
    let start = item_range(src, item).start;
    let open = src.offset(e.brace_token.span.open().end());
    let mut out = src.text[start..open].to_owned();
    let mut kept = 0;
    for v in &e.variants {
        if mentioned.contains(&v.ident.to_string()) {
            out.push_str("\n    ");
            out.push_str(src.slice(item_range(src, v)));
            out.push(',');
            kept += 1;
        }
    }
    out.push_str(&format!(
        "\n    // … y {} variantes más que no menciona la tarea\n}}",
        e.variants.len() - kept
    ));
    out
}

/// Los tipos de la sección de tipos alcanzables desde `seeds`, en ese orden
/// y hasta `max` caracteres.
fn reachable_types(
    code: &str,
    seeds: &[String],
    mentioned: &BTreeSet<String>,
    max: usize,
) -> Option<String> {
    let src = Src::new(code);
    let file = syn::parse_file(code).ok()?;
    let mut by_name: HashMap<String, (String, BTreeSet<String>)> = HashMap::new();
    for item in &file.items {
        let name = match item {
            Item::Struct(i) => i.ident.to_string(),
            Item::Enum(i) => i.ident.to_string(),
            Item::Type(i) => i.ident.to_string(),
            Item::Trait(i) => i.ident.to_string(),
            _ => continue,
        };
        by_name.insert(name, (type_text(&src, item, mentioned), idents(item)));
    }
    let mut out = String::new();
    let mut seen = BTreeSet::new();
    let mut queue: VecDeque<String> = seeds.iter().cloned().collect();
    while let Some(name) = queue.pop_front() {
        let Some((text, refs)) = by_name.get(&name) else {
            continue;
        };
        if !seen.insert(name) {
            continue;
        }
        if !out.is_empty() && out.len() + text.len() > max {
            continue;
        }
        if !out.is_empty() {
            out.push_str("\n\n");
        }
        out.push_str(text);
        queue.extend(refs.iter().cloned());
    }
    Some(out)
}

/// El fichero actual sin la función objetivo: los `use`, los demás items y
/// las demás funciones solo con su firma.
fn outline(current: &str, target: &str) -> Result<String, String> {
    let src = Src::new(current);
    let file = parse(current, "el fichero actual")?;
    let mut parts: Vec<String> = Vec::new();
    for item in &file.items {
        match item {
            Item::Fn(f) if f.sig.ident == target => {}
            Item::Fn(f) => {
                let sig = src.offset(f.sig.span().end());
                parts.push(format!("{} {{ … }}", &current[sig_start(&src, f)..sig]));
            }
            i if is_test_mod(i) => {}
            other => parts.push(src.slice(item_range(&src, other)).to_owned()),
        }
    }
    Ok(parts.join("\n\n"))
}

/// La entrada del Patch Student, a partir de la de `build_input` y del
/// fichero actual. Lo que más pesa va al final: la función a implementar.
pub fn fn_input(input: &str, current: &str, target: &str) -> Result<String, String> {
    let file = parse(current, "el fichero actual")?;
    let f = find_fn(&file, target)
        .ok_or_else(|| format!("el fichero no tiene la función `{target}`"))?;
    let src = Src::new(current);
    let target_text = src.slice(item_range(&src, f));
    let secs = sections(input);
    let get = |p: &str| secs.iter().find(|(h, _)| h.starts_with(p));

    let mut out = String::new();
    // Primero lo que nombra la firma (el flujo), después el resto.
    let mut seeds: Vec<String> = idents(&f.sig).into_iter().collect();
    seeds.extend(idents(&f.block));
    seeds.extend(pascal_words(target_text));
    let mut names = mentioned(current);
    for (h, b) in secs.iter().filter(|(h, _)| {
        ["Tarea", "Operación", "Reglas y decisiones"]
            .iter()
            .any(|p| h.starts_with(p))
    }) {
        if h.starts_with("Tarea") {
            seeds.extend(pascal_words(b));
        }
        names.extend(mentioned(b));
        out.push_str(&format!("# {h}\n{b}\n\n"));
    }
    if let Some((_, b)) = get("Tipos de src/generated/") {
        let code = answer_text(b);
        let types = reachable_types(&code, &seeds, &names, MAX_TYPES_CHARS)
            .unwrap_or_else(|| code.chars().take(MAX_TYPES_CHARS).collect());
        if !types.trim().is_empty() {
            out.push_str(&format!(
                "# Tipos que usa\n```rust\n{}\n```\n\n",
                types.trim_end()
            ));
        }
    }
    if let Some((h, b)) = get("Código de apoyo") {
        out.push_str(&format!("# {h}\n{b}\n\n"));
    }
    let where_ = get("Fichero").map_or("", |(_, b)| b.trim());
    out.push_str(&format!(
        "# Fichero actual\n{where_}\n\n```rust\n{}\n```\n\n# Función a implementar\n```rust\n{}\n```\n",
        outline(current, target)?,
        target_text.trim_end()
    ));
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const STUB: &str = r#"//! Pedidos: los pasos que no salen de las reglas.

#[allow(unused_imports)]
use crate::generated::errors::BusinessError;
use crate::generated::errors::OpError;
use crate::generated::flows::*;

/// Comprueba el pedido.
pub async fn check(flow: &mut OrderFlow) -> Result<(), OpError> {
    let _ = flow;
    Err(OpError::NotImplemented(String::from("check")))
}

/// Calcula el total.
pub async fn total(flow: &mut OrderFlow) -> Result<(), OpError> {
    let _ = flow;
    Err(OpError::NotImplemented(String::from("total")))
}
"#;

    const TEACHER: &str = r#"//! Pedidos: los pasos que no salen de las reglas.

#[allow(unused_imports)]
use crate::generated::errors::BusinessError;
use crate::generated::errors::OpError;
use crate::generated::flows::*;
use rust_decimal::Decimal;
use crate::support::money;

/// Comprueba el pedido.
pub async fn check(flow: &mut OrderFlow) -> Result<(), OpError> {
    if flow.lines.is_empty() {
        return Err(BusinessError::EmptyOrder.into());
    }
    Ok(())
}

/// Calcula el total.
pub async fn total(flow: &mut OrderFlow) -> Result<(), OpError> {
    flow.total = Some(sum(&flow.lines) + money::fee());
    Ok(())
}

fn sum(lines: &[Line]) -> Decimal {
    lines.iter().map(|l| l.amount).sum()
}

#[cfg(test)]
mod tests {
    #[test]
    fn r_001_vacio() {}
}
"#;

    #[test]
    fn a_service_stub_is_a_stub_too() {
        let s = "pub async fn handle(state: &AppState, request: Req) -> Result<Resp, Status> {\n    let _ = (state, request);\n    Err(Status::unimplemented(\"GetOrder todavía no está implementada\"))\n}\n";
        assert_eq!(stubs(s).unwrap(), ["handle"]);
        assert_eq!(stub_marks(s), 1);
        assert_eq!(stub_marks("Err(OpError::NotImplemented(x))"), 1);
    }

    #[test]
    fn finds_stubs_and_targets() {
        assert_eq!(stubs(STUB).unwrap(), ["check", "total"]);
        assert_eq!(targets(STUB, TEACHER).unwrap(), ["check", "total"]);
        assert!(stubs(TEACHER).unwrap().is_empty());
    }

    #[test]
    fn answer_text_takes_the_longest_block() {
        assert_eq!(answer_text("fn a() {}"), "fn a() {}");
        assert_eq!(
            answer_text("Aquí está:\n```rust\nfn a() {}\n```\nY esto:\n```\nx\n```"),
            "fn a() {}"
        );
        assert_eq!(answer_text("```rust\nfn a() {}\n"), "fn a() {}");
    }

    #[test]
    fn derives_the_answer_and_the_file_without_it() {
        let d = derive(STUB, TEACHER, "total").unwrap();
        // La respuesta: sus `use`, la función sin doc y su auxiliar.
        assert!(
            d.answer.starts_with(
                "use rust_decimal::Decimal;\nuse crate::support::money;\n\npub async fn total("
            ),
            "{}",
            d.answer
        );
        assert!(d.answer.contains("fn sum(lines"), "{}", d.answer);
        assert!(!d.answer.contains("Calcula el total"), "{}", d.answer);
        // El fichero actual: `total` vuelve a su stub; `check` sigue hecha.
        assert_eq!(stubs(&d.current).unwrap(), ["total"]);
        assert!(!d.current.contains("fn sum("), "{}", d.current);
        assert!(!d.current.contains("rust_decimal"), "{}", d.current);
        assert!(d.current.contains("BusinessError::EmptyOrder"));
        assert!(d.current.contains("mod tests"));

        let c = derive(STUB, TEACHER, "check").unwrap();
        assert!(c.answer.starts_with("pub async fn check("), "{}", c.answer);
        assert!(c.current.contains("fn sum("), "la auxiliar es de total");
    }

    #[test]
    fn applies_only_the_body_uses_and_helpers() {
        let d = derive(STUB, TEACHER, "total").unwrap();
        // El Student cambia la firma, repite `check` y trae un `use` que ya
        // estaba: nada de eso cuenta.
        let answer = "```rust\nuse crate::generated::errors::OpError;\nuse rust_decimal::Decimal;\nuse crate::support::money;\n\npub fn total(x: u8) { flow.total = Some(sum(&flow.lines) + money::fee()); }\n\npub async fn check() {}\n\nfn sum(lines: &[Line]) -> Decimal { lines.iter().map(|l| l.amount).sum() }\n```";
        let frag = validate(answer, &d.current, "total").unwrap();
        assert_eq!(frag.ignored, ["check"]);
        assert_eq!(frag.uses.len(), 2);
        let out = apply(&d.current, &frag).unwrap();
        assert!(out.contains("/// Calcula el total.\npub async fn total(flow: &mut OrderFlow) -> Result<(), OpError> {"), "{out}");
        assert!(
            out.contains("return Err(BusinessError::EmptyOrder.into());"),
            "check intacta"
        );
        assert!(stubs(&out).unwrap().is_empty());
        // La auxiliar va antes de los tests.
        assert!(out.find("fn sum(").unwrap() < out.find("mod tests").unwrap());
    }

    #[test]
    fn rejects_what_is_not_a_fragment() {
        let d = derive(STUB, TEACHER, "total").unwrap();
        let err = |a: &str| validate(a, &d.current, "total").unwrap_err();
        assert!(err("").contains("vacía"));
        assert!(err("fn total( {").contains("no es Rust válido"));
        assert!(err("fn otra() {}").contains("falta la función `total`"));
        assert!(err("pub struct X;\nfn total() {}").contains("sobra: pub struct X;"));
        assert!(err("fn total() { todo!() }").contains("sin implementar"));
        assert!(err("fn total() { Err(OpError::NotImplemented(x)) }").contains("sin implementar"));
    }

    #[test]
    fn eligible_tasks_name_one_stub_and_ask_for_no_tests() {
        let input = |task: &str| format!("# Tarea\n{task}\n\n# Fichero\nx\n");
        let ok = input(
            "Implementa `total`.\n\nCriterios de aceptación:\n- total suma\n- `cargo test` pasa",
        );
        assert_eq!(eligible(&ok, STUB).unwrap(), "total");
        let tests = input(
            "Implementa `total`.\n\nCriterios de aceptación:\n- Un test r_001_... comprueba la suma",
        );
        assert!(eligible(&tests, STUB).unwrap_err().contains("ask for tests"));
        let both = input("Implementa `check` y `total`.");
        assert!(eligible(&both, STUB).unwrap_err().contains("check, total"));
        assert!(
            eligible(&input("Implementa `totals`."), STUB)
                .unwrap_err()
                .contains("does not name")
        );
        assert!(!asks_for_tests(
            "Criterios de aceptación:\n- cargo build y cargo test pasan"
        ));
    }

    #[test]
    fn big_enums_keep_the_mentioned_variants() {
        let variants: String = (0..30)
            .map(|i| format!("    /// Doc {i}.\n    Error{i},\n"))
            .collect();
        let code = format!("pub enum BusinessError {{\n{variants}}}\n");
        let names = mentioned("da ERROR_3 o Error7");
        let out = reachable_types(&code, &["BusinessError".into()], &names, 6_000).unwrap();
        assert_eq!(
            out,
            "pub enum BusinessError {\n    /// Doc 3.\n    Error3,\n    /// Doc 7.\n    Error7,\n    // … y 28 variantes más que no menciona la tarea\n}"
        );
    }

    #[test]
    fn input_ends_with_the_function() {
        let d = derive(STUB, TEACHER, "total").unwrap();
        let input = "# Tarea\nImplementa total con OrderFlow.\n\n# Fichero\n`pedidos/src/ops/order.rs` del módulo `pedidos` (service).\n\n# Firma generada\n```rust\nfn x() {}\n```\n\n# Operación\n```json\n{}\n```\n\n# Reglas y decisiones\n```json\n{}\n```\n\n# Tipos de src/generated/ que usa\n```rust\n// pedidos/src/generated/flows.rs\npub struct OrderFlow {\n    pub lines: Vec<Line>,\n    pub total: Option<Decimal>,\n}\n\npub struct Unrelated {\n    pub x: u8,\n}\n\npub struct Line {\n    pub amount: Decimal,\n}\n```\n";
        let out = fn_input(input, &d.current, "total").unwrap();
        let order: Vec<&str> = sections(&out).iter().map(|(h, _)| *h).collect();
        assert_eq!(
            order,
            [
                "Tarea",
                "Operación",
                "Reglas y decisiones",
                "Tipos que usa",
                "Fichero actual",
                "Función a implementar"
            ]
        );
        assert!(out.contains("pub struct Line"), "{out}");
        assert!(!out.contains("Unrelated"), "{out}");
        assert!(!out.contains("Firma generada"));
        assert!(
            out.contains("pub async fn check(flow: &mut OrderFlow) -> Result<(), OpError> { … }"),
            "{out}"
        );
        assert!(
            out.trim_end()
                .ends_with("Err(OpError::NotImplemented(String::from(\"total\")))\n}\n```"),
            "{out}"
        );
        assert_eq!(stub_from_input(input).unwrap(), "fn x() {}");
    }
}
