//! Dominios dentro de un backend: cómo se podría dividir un monolito.
//!
//! En un monolito las carpetas suelen ser capas (`controllers/`, `models/`,
//! `routes/`), no dominios. Aquí se monta un grafo con los ficheros, las
//! tablas o modelos que tocan (hechos `data_access` y modelos de ORM) y los
//! grupos de rutas de sus endpoints, unidos por imports y usos. Las cadenas
//! endpoint → controlador → modelo → tabla quedan juntas, y se buscan las
//! comunidades con Louvain: cada una es un dominio candidato.
//!
//! Lo que usan casi todos (el controlador base, la tabla de usuarios, el
//! fichero de rutas) pegaría todos los dominios en uno: se aparta antes como
//! núcleo compartido.
//!
//! Es una propuesta, sin LLM y determinista. La decisión de dividir es de la
//! persona (ver [`super::modules`]).

use std::collections::{BTreeMap, BTreeSet, HashMap};

use serde::Serialize;

use super::endpoints::Endpoint;
use super::facts::{Fact, FactData};
use super::modules::{Module, inside, route_group};

/// Ficheros de código que necesita un backend para proponer su división.
pub const MIN_FILES: usize = 8;
/// Un nodo es del núcleo compartido si se relaciona con al menos este número
/// de ficheros, y además con esta fracción de los ficheros del backend o con
/// muchos más que lo normal en él (valor atípico: Q3 + 3·IQR).
const MIN_HUB: usize = 6;
const HUB_SHARE: f64 = 0.2;
/// Un fichero que toca este número de tablas o modelos los orquesta a todos:
/// va al núcleo compartido.
const ENTITY_HUB: usize = 8;
/// Ficheros que necesita una comunidad para ser un dominio.
const MIN_DOMAIN_FILES: usize = 3;
/// Carpetas que no son dominio: código generado, scripts sueltos, semillas y
/// migraciones (tocan todas las tablas y pegarían todos los dominios).
const SKIP_DIRS: &[&str] = &[
    "generated",
    "__generated__",
    "scripts",
    "script",
    "seeds",
    "seeders",
    "migrations",
    "fixtures",
];
/// Ejemplos por dependencia entre dominios.
const MAX_EXAMPLES: usize = 3;
/// Un fichero con endpoints de este número de grupos de rutas es un router
/// (`routes/api.php`): va al núcleo compartido.
const ROUTER_GROUPS: usize = 3;

/// Un fichero de código (sin pruebas ni generados), con las rutas relativas
/// a la carpeta analizada.
pub struct FileInput<'a> {
    pub path: &'a str,
    pub lines: usize,
    /// Ficheros del proyecto que importa.
    pub imports: &'a [String],
    pub endpoints: &'a [Endpoint],
}

/// Propuesta de división de un backend.
#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct Split {
    /// Carpeta del módulo ('' = raíz).
    pub module: String,
    /// Modularidad de la división (de -0.5 a 1). Por encima de 0.3 los
    /// dominios están claramente separados; cerca de 0, el código está tan
    /// entrelazado que dividirlo cuesta.
    pub modularity: f64,
    pub domains: Vec<Domain>,
    /// Núcleo compartido: lo que usan varios dominios.
    pub shared: Vec<Shared>,
    pub dependencies: Vec<DomainDependency>,
    /// Orden de extracción, primero aquello de lo que dependen los demás. Un
    /// paso con varios dominios es un ciclo: se mueven juntos o se rompe antes.
    pub order: Vec<Vec<String>>,
    /// Ficheros sin relación con los demás: no entran en ningún dominio.
    pub loose_files: usize,
}

#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct Domain {
    /// Nombre propuesto: su tabla o modelo principal, su grupo de rutas o su
    /// carpeta.
    pub name: String,
    pub files: Vec<String>,
    pub lines: usize,
    pub endpoints: usize,
    /// Tablas o modelos que son de este dominio.
    pub entities: Vec<String>,
    /// Grupos de rutas (`/orders`).
    pub routes: Vec<String>,
    /// Peso de sus relaciones internas sobre el total (de 0 a 1), sin contar
    /// el núcleo compartido.
    pub cohesion: f64,
}

#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct Shared {
    /// Ruta del fichero o nombre de la tabla.
    pub name: String,
    /// file, entity o route.
    pub kind: String,
    /// Dominios que lo usan.
    pub used_by: Vec<String>,
}

#[derive(Serialize, Debug, Clone, PartialEq)]
pub struct DomainDependency {
    pub from: String,
    pub to: String,
    /// import (un fichero importa otro) o data (un fichero usa una tabla del
    /// otro dominio).
    pub kind: String,
    pub count: usize,
    /// `a.js → b.js` o `a.php → orders`.
    pub examples: Vec<String>,
}

/// Propuestas de división de los backends con dos o más dominios.
pub fn analyze(modules: &[Module], files: &[FileInput], facts: &[Fact]) -> Vec<Split> {
    let mut entities: HashMap<&str, BTreeSet<String>> = HashMap::new();
    for f in facts {
        let raw = match &f.data {
            FactData::DataAccess { entity, .. } => entity.as_str(),
            FactData::Type {
                source,
                table,
                name,
                ..
            } if source == "orm_model" => {
                if table.is_empty() {
                    name.as_str()
                } else {
                    table.as_str()
                }
            }
            _ => continue,
        };
        if let Some(e) = entity_key(raw) {
            entities.entry(f.file.as_str()).or_default().insert(e);
        }
    }
    let dirs: Vec<&str> = modules.iter().map(|m| m.path.as_str()).collect();
    let owner = |path: &str| {
        dirs.iter()
            .copied()
            .filter(|d| inside(path, d))
            .max_by_key(|d| d.len())
    };
    modules
        .iter()
        .filter(|m| matches!(m.kind.as_str(), "backend" | "fullstack"))
        .filter_map(|m| {
            let own: Vec<&FileInput> = files
                .iter()
                .filter(|f| owner(f.path) == Some(m.path.as_str()))
                .filter(|f| !f.path.split('/').any(|c| SKIP_DIRS.contains(&c)))
                .collect();
            split(&m.path, &own, &entities)
        })
        .collect()
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    File,
    Entity,
    Route,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Kind::File => "file",
            Kind::Entity => "entity",
            Kind::Route => "route",
        }
    }
}

struct Node {
    kind: Kind,
    name: String,
}

fn split(
    module: &str,
    files: &[&FileInput],
    entities: &HashMap<&str, BTreeSet<String>>,
) -> Option<Split> {
    if files.len() < MIN_FILES {
        return None;
    }
    // 1. Nodos (ficheros, tablas, rutas) y aristas.
    let mut nodes: Vec<Node> = files
        .iter()
        .map(|f| Node {
            kind: Kind::File,
            name: f.path.to_owned(),
        })
        .collect();
    let by_path: HashMap<&str, usize> =
        files.iter().enumerate().map(|(i, f)| (f.path, i)).collect();
    let mut extra: BTreeMap<(u8, String), usize> = BTreeMap::new();
    let mut imports: Vec<(usize, usize)> = Vec::new();
    let mut uses: Vec<(usize, (u8, String))> = Vec::new();
    let mut router = vec![false; files.len()];
    for (i, f) in files.iter().enumerate() {
        let targets: Vec<usize> = f
            .imports
            .iter()
            .filter_map(|t| by_path.get(t.as_str()).copied())
            .filter(|&j| j != i)
            .collect();
        imports.extend(targets.iter().map(|&j| (i, j)));
        for e in entities.get(f.path).into_iter().flatten() {
            uses.push((i, (0, e.clone())));
        }
        let routes: BTreeSet<String> = f
            .endpoints
            .iter()
            .map(|e| route_group(&e.route))
            .filter(|r| r != "/")
            .collect();
        router[i] = routes.len() >= ROUTER_GROUPS;
        for r in routes {
            if !router[i] {
                uses.push((i, (1, r)));
                continue;
            }
            // Un router declara las rutas de todos: cada grupo va a los
            // ficheros que importa con su nombre (`/orders` → OrderController).
            let Some(key) = entity_key(r.trim_start_matches('/')) else {
                continue;
            };
            for &j in &targets {
                if stem_key(files[j].path).starts_with(&key) {
                    uses.push((j, (1, r.clone())));
                }
            }
        }
    }
    for (_, key) in &uses {
        extra.entry(key.clone()).or_insert(0);
    }
    for (key, idx) in extra.iter_mut() {
        *idx = nodes.len();
        nodes.push(Node {
            kind: if key.0 == 0 {
                Kind::Entity
            } else {
                Kind::Route
            },
            name: key.1.clone(),
        });
    }
    let mut weights: BTreeMap<(usize, usize), f64> = BTreeMap::new();
    let mut link = |a: usize, b: usize| {
        *weights.entry((a.min(b), a.max(b))).or_default() += 1.0;
    };
    for &(a, b) in &imports {
        link(a, b);
    }
    for (a, key) in &uses {
        link(*a, extra[key]);
    }

    // 2. Núcleo compartido: nodos unidos a muchos ficheros.
    let mut file_neighbors = vec![0usize; nodes.len()];
    let mut entity_neighbors = vec![0usize; nodes.len()];
    for &(a, b) in weights.keys() {
        for (x, y) in [(a, b), (b, a)] {
            match nodes[y].kind {
                Kind::File => file_neighbors[x] += 1,
                Kind::Entity => entity_neighbors[x] += 1,
                Kind::Route => {}
            }
        }
    }
    let share = (HUB_SHARE * files.len() as f64).ceil() as usize;
    let threshold = MIN_HUB.max(share.min(outlier(&file_neighbors)));
    let hub: Vec<bool> = (0..nodes.len())
        .map(|i| {
            file_neighbors[i] >= threshold
                || (nodes[i].kind == Kind::File && (router[i] || entity_neighbors[i] >= ENTITY_HUB))
        })
        .collect();

    // 3. Comunidades sin el núcleo.
    let edges: Vec<(usize, usize, f64)> = weights
        .iter()
        .filter(|((a, b), _)| !hub[*a] && !hub[*b])
        .map(|(&(a, b), &w)| (a, b, w))
        .collect();
    let comm = louvain(nodes.len(), &edges);
    let modularity = modularity(&comm, &edges);

    // 4. Dominios: comunidades con al menos MIN_DOMAIN_FILES ficheros.
    let mut members: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for (i, &c) in comm.iter().enumerate() {
        if !hub[i] {
            members.entry(c).or_default().push(i);
        }
    }
    members.retain(|_, m| {
        m.iter().filter(|&&i| nodes[i].kind == Kind::File).count() >= MIN_DOMAIN_FILES
    });
    if members.len() < 2 {
        return None;
    }
    let mut domain_of: Vec<Option<usize>> = vec![None; nodes.len()];
    let mut domains: Vec<Domain> = Vec::new();
    let mut used_names: BTreeSet<String> = BTreeSet::new();
    for m in members.values() {
        let d = domains.len();
        for &i in m {
            domain_of[i] = Some(d);
        }
        let of =
            |k: Kind| -> Vec<usize> { m.iter().copied().filter(|&i| nodes[i].kind == k).collect() };
        let (fs, es, rs) = (of(Kind::File), of(Kind::Entity), of(Kind::Route));
        let (mut internal, mut external) = (0.0, 0.0);
        for &(a, b, w) in &edges {
            match (domain_of_member(m, a), domain_of_member(m, b)) {
                (true, true) => internal += w,
                (true, false) | (false, true) => external += w,
                _ => {}
            }
        }
        let busiest = |ids: &[usize]| {
            ids.iter()
                .copied()
                .max_by_key(|&i| (file_neighbors[i], std::cmp::Reverse(i)))
        };
        let base = busiest(&es)
            .or_else(|| busiest(&rs))
            .map(|i| nodes[i].name.trim_start_matches('/').to_owned())
            .or_else(|| busiest(&fs).map(|i| file_stem(&nodes[i].name).to_lowercase()))
            .unwrap_or_default();
        let mut name = if base.is_empty() {
            "dominio".to_owned()
        } else {
            base
        };
        let stem = name.clone();
        let mut n = 2;
        while !used_names.insert(name.clone()) {
            name = format!("{stem}-{n}");
            n += 1;
        }
        domains.push(Domain {
            name,
            files: fs.iter().map(|&i| nodes[i].name.clone()).collect(),
            lines: fs.iter().map(|&i| files[i].lines).sum(),
            endpoints: fs.iter().map(|&i| files[i].endpoints.len()).sum(),
            entities: es.iter().map(|&i| nodes[i].name.clone()).collect(),
            routes: rs.iter().map(|&i| nodes[i].name.clone()).collect(),
            cohesion: round2(if internal + external > 0.0 {
                internal / (internal + external)
            } else {
                1.0
            }),
        });
    }
    let loose_files = (0..files.len())
        .filter(|&i| !hub[i] && domain_of[i].is_none())
        .count();

    // 5. Núcleo compartido y quién lo usa.
    let mut shared_users: BTreeMap<usize, BTreeSet<usize>> = BTreeMap::new();
    for &(a, b) in weights.keys() {
        for (h, other) in [(a, b), (b, a)] {
            if hub[h] {
                let e = shared_users.entry(h).or_default();
                if let Some(d) = domain_of[other] {
                    e.insert(d);
                }
            }
        }
    }
    let mut shared: Vec<Shared> = shared_users
        .into_iter()
        .map(|(h, ds)| Shared {
            name: nodes[h].name.clone(),
            kind: nodes[h].kind.name().to_owned(),
            used_by: ds.into_iter().map(|d| domains[d].name.clone()).collect(),
        })
        .collect();
    shared.sort_by(|a, b| {
        b.used_by
            .len()
            .cmp(&a.used_by.len())
            .then(a.name.cmp(&b.name))
    });

    // 6. Dependencias entre dominios.
    let mut deps: BTreeMap<(usize, usize, &str), (usize, Vec<String>)> = BTreeMap::new();
    let mut add = |from: usize, to: usize, kind: &'static str, example: String| {
        let e = deps.entry((from, to, kind)).or_default();
        e.0 += 1;
        if e.1.len() < MAX_EXAMPLES {
            e.1.push(example);
        }
    };
    for &(a, b) in &imports {
        if let (Some(da), Some(db)) = (domain_of[a], domain_of[b])
            && da != db
        {
            add(
                da,
                db,
                "import",
                format!("{} → {}", nodes[a].name, nodes[b].name),
            );
        }
    }
    for (a, key) in &uses {
        let e = extra[key];
        if nodes[e].kind == Kind::Entity
            && let (Some(da), Some(de)) = (domain_of[*a], domain_of[e])
            && da != de
        {
            add(
                da,
                de,
                "data",
                format!("{} → {}", nodes[*a].name, nodes[e].name),
            );
        }
    }
    let mut graph = vec![BTreeSet::new(); domains.len()];
    for &(from, to, _) in deps.keys() {
        graph[from].insert(to);
    }
    let dependencies = deps
        .into_iter()
        .map(|((from, to, kind), (count, examples))| DomainDependency {
            from: domains[from].name.clone(),
            to: domains[to].name.clone(),
            kind: kind.to_owned(),
            count,
            examples,
        })
        .collect();
    let order = tarjan(&graph)
        .into_iter()
        .map(|scc| {
            let mut names: Vec<String> = scc.into_iter().map(|d| domains[d].name.clone()).collect();
            names.sort();
            names
        })
        .collect();

    Some(Split {
        module: module.to_owned(),
        modularity: round2(modularity),
        domains,
        shared,
        dependencies,
        order,
        loose_files,
    })
}

fn domain_of_member(members: &[usize], node: usize) -> bool {
    members.binary_search(&node).is_ok()
}

fn round2(x: f64) -> f64 {
    (x * 100.0).round() / 100.0
}

/// Clave de una tabla o modelo: `App\Models\OrderItem`, `order_items` y
/// `OrderItems` dan `orderitem`.
fn entity_key(raw: &str) -> Option<String> {
    let last = raw
        .rsplit(['\\', '.', '/', ':'])
        .find(|s| !s.trim().is_empty())?;
    let mut s: String = last
        .chars()
        .filter(|c| c.is_alphanumeric())
        .collect::<String>()
        .to_lowercase();
    if s.len() > 4 && s.ends_with("ies") {
        s.truncate(s.len() - 3);
        s.push('y');
    } else if s.len() > 4
        && ["ches", "shes", "sses", "xes"]
            .iter()
            .any(|e| s.ends_with(e))
    {
        s.truncate(s.len() - 2);
    } else if s.len() > 3 && s.ends_with('s') && !s.ends_with("ss") && !s.ends_with("us") {
        s.pop();
    }
    (!s.is_empty() && !s.chars().all(|c| c.is_ascii_digit())).then_some(s)
}

/// Nombre de un fichero sin extensión, en minúsculas y sin separadores
/// (`Http/OrderController.php` → `ordercontroller`).
fn stem_key(path: &str) -> String {
    file_stem(path)
        .chars()
        .filter(|c| c.is_alphanumeric())
        .collect::<String>()
        .to_lowercase()
}

/// Nombre de un fichero hasta el primer punto (`booking.controller.ts` →
/// `booking`).
fn file_stem(path: &str) -> &str {
    let name = path.rsplit('/').next().unwrap_or(path);
    name.split('.').next().unwrap_or(name)
}

/// Valor atípico por arriba (Q3 + 3·IQR) de los grados no nulos.
fn outlier(degrees: &[usize]) -> usize {
    let mut d: Vec<usize> = degrees.iter().copied().filter(|&n| n > 0).collect();
    if d.is_empty() {
        return usize::MAX;
    }
    d.sort_unstable();
    let (q1, q3) = (d[d.len() / 4], d[d.len() * 3 / 4]);
    q3 + 3 * (q3 - q1)
}

/// Louvain: comunidades que maximizan la modularidad. Determinista: los
/// nodos se visitan siempre en el mismo orden. Devuelve la comunidad de cada
/// nodo.
fn louvain(n: usize, edges: &[(usize, usize, f64)]) -> Vec<usize> {
    let mut node_comm: Vec<usize> = (0..n).collect();
    let m2: f64 = 2.0 * edges.iter().map(|e| e.2).sum::<f64>();
    if m2 == 0.0 {
        return node_comm;
    }
    let mut cur_n = n;
    let mut cur_edges = edges.to_vec();
    for _level in 0..32 {
        let mut adj: Vec<Vec<(usize, f64)>> = vec![Vec::new(); cur_n];
        let mut k = vec![0.0; cur_n];
        for &(a, b, w) in &cur_edges {
            if a == b {
                k[a] += 2.0 * w;
            } else {
                adj[a].push((b, w));
                adj[b].push((a, w));
                k[a] += w;
                k[b] += w;
            }
        }
        let mut comm: Vec<usize> = (0..cur_n).collect();
        let mut tot = k.clone();
        let mut moved_any = false;
        for _pass in 0..100 {
            let mut moved = false;
            for i in 0..cur_n {
                let ci = comm[i];
                tot[ci] -= k[i];
                let mut links: BTreeMap<usize, f64> = BTreeMap::new();
                for &(j, w) in &adj[i] {
                    *links.entry(comm[j]).or_default() += w;
                }
                let gain = |c: usize, w: f64| w - tot[c] * k[i] / m2;
                let (mut best, mut best_gain) =
                    (ci, gain(ci, links.get(&ci).copied().unwrap_or(0.0)));
                for (&c, &w) in &links {
                    let g = gain(c, w);
                    if g > best_gain + 1e-12 {
                        (best, best_gain) = (c, g);
                    }
                }
                tot[best] += k[i];
                if best != ci {
                    comm[i] = best;
                    moved = true;
                    moved_any = true;
                }
            }
            if !moved {
                break;
            }
        }
        if !moved_any {
            break;
        }
        let mut ids: HashMap<usize, usize> = HashMap::new();
        for c in comm.iter_mut() {
            let next = ids.len();
            *c = *ids.entry(*c).or_insert(next);
        }
        for c in node_comm.iter_mut() {
            *c = comm[*c];
        }
        let mut agg: BTreeMap<(usize, usize), f64> = BTreeMap::new();
        for &(a, b, w) in &cur_edges {
            let (x, y) = (comm[a], comm[b]);
            *agg.entry((x.min(y), x.max(y))).or_default() += w;
        }
        cur_edges = agg.into_iter().map(|((a, b), w)| (a, b, w)).collect();
        cur_n = ids.len();
    }
    node_comm
}

/// Modularidad de una partición: Σ (L_c/m − (d_c/2m)²).
fn modularity(comm: &[usize], edges: &[(usize, usize, f64)]) -> f64 {
    let m: f64 = edges.iter().map(|e| e.2).sum();
    if m == 0.0 {
        return 0.0;
    }
    let mut internal: HashMap<usize, f64> = HashMap::new();
    let mut degree: HashMap<usize, f64> = HashMap::new();
    for &(a, b, w) in edges {
        if comm[a] == comm[b] {
            *internal.entry(comm[a]).or_default() += w;
        }
        *degree.entry(comm[a]).or_default() += w;
        *degree.entry(comm[b]).or_default() += w;
    }
    degree
        .iter()
        .map(|(c, d)| internal.get(c).copied().unwrap_or(0.0) / m - (d / (2.0 * m)).powi(2))
        .sum()
}

/// Componentes fuertemente conexas (Tarjan), cada una después de aquellas de
/// las que depende: es el orden de extracción.
fn tarjan(graph: &[BTreeSet<usize>]) -> Vec<Vec<usize>> {
    struct State<'a> {
        graph: &'a [BTreeSet<usize>],
        index: Vec<Option<usize>>,
        low: Vec<usize>,
        on_stack: Vec<bool>,
        stack: Vec<usize>,
        next: usize,
        out: Vec<Vec<usize>>,
    }
    fn visit(s: &mut State, v: usize) {
        s.index[v] = Some(s.next);
        s.low[v] = s.next;
        s.next += 1;
        s.stack.push(v);
        s.on_stack[v] = true;
        for &w in s.graph[v].iter() {
            match s.index[w] {
                None => {
                    visit(s, w);
                    s.low[v] = s.low[v].min(s.low[w]);
                }
                Some(iw) if s.on_stack[w] => s.low[v] = s.low[v].min(iw),
                _ => {}
            }
        }
        if Some(s.low[v]) == s.index[v] {
            let mut scc = Vec::new();
            while let Some(w) = s.stack.pop() {
                s.on_stack[w] = false;
                scc.push(w);
                if w == v {
                    break;
                }
            }
            s.out.push(scc);
        }
    }
    let n = graph.len();
    let mut s = State {
        graph,
        index: vec![None; n],
        low: vec![0; n],
        on_stack: vec![false; n],
        stack: Vec::new(),
        next: 0,
        out: Vec::new(),
    };
    for v in 0..n {
        if s.index[v].is_none() {
            visit(&mut s, v);
        }
    }
    s.out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Monolito Laravel por capas: los dominios salen por las cadenas
    /// ruta → controlador → servicio → modelo, no por las carpetas.
    #[test]
    fn splits_a_layered_monolith() {
        let d = tempfile::tempdir().unwrap();
        let w = |p: &str, c: &str| {
            let p = d.path().join(p);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, c).unwrap();
        };
        w(
            "composer.json",
            r#"{"name":"clinic/app","require":{"laravel/framework":"^10"}}"#,
        );
        w(
            "app/Models/User.php",
            "<?php\nnamespace App\\Models;\nclass User extends Model { protected $table = 'users'; }\n",
        );
        for (model, extra, service_uses) in [
            ("Order", "OrderLine", ""),
            ("Patient", "Appointment", ""),
            ("Invoice", "", "use App\\Models\\Order;\n"),
        ] {
            w(
                &format!("app/Models/{model}.php"),
                &format!("<?php\nnamespace App\\Models;\nclass {model} extends Model {{}}\n"),
            );
            let mut extra_use = String::new();
            let mut extra_call = String::new();
            if !extra.is_empty() {
                w(
                    &format!("app/Models/{extra}.php"),
                    &format!("<?php\nnamespace App\\Models;\nclass {extra} extends Model {{}}\n"),
                );
                extra_use = format!("use App\\Models\\{extra};\n");
                extra_call = format!("{extra}::create([]);\n");
            }
            let order_call = if service_uses.is_empty() {
                ""
            } else {
                "Order::find(1);\n"
            };
            w(
                &format!("app/Services/{model}Service.php"),
                &format!(
                    "<?php\nnamespace App\\Services;\nuse App\\Models\\{model};\nuse App\\Models\\User;\n{extra_use}{service_uses}class {model}Service {{\nfunction create($u) {{\n$user = User::find($u);\n{extra_call}{order_call}return {model}::create([]);\n}}\n}}\n"
                ),
            );
            w(
                &format!("app/Http/Controllers/{model}Controller.php"),
                &format!(
                    "<?php\nnamespace App\\Http\\Controllers;\nuse App\\Models\\{model};\nuse App\\Models\\User;\nuse App\\Services\\{model}Service;\nclass {model}Controller extends Controller {{\nfunction index() {{ User::find(1); return {model}::all(); }}\nfunction store() {{ return (new {model}Service)->create(1); }}\n}}\n"
                ),
            );
        }
        w(
            "routes/api.php",
            "<?php\nuse App\\Http\\Controllers\\OrderController;\nuse App\\Http\\Controllers\\PatientController;\nuse App\\Http\\Controllers\\InvoiceController;\nRoute::get('/orders', [OrderController::class, 'index']);\nRoute::post('/orders', [OrderController::class, 'store']);\nRoute::get('/patients', [PatientController::class, 'index']);\nRoute::get('/invoices', [InvoiceController::class, 'index']);\n",
        );

        let out = super::super::analyze(d.path(), |_| {}).unwrap();
        let [split] = out.report.domains.as_slice() else {
            panic!("{:#?}", out.report.domains);
        };
        let names: BTreeSet<&str> = split.domains.iter().map(|d| d.name.as_str()).collect();
        assert_eq!(names, ["invoice", "order", "patient"].into(), "{split:#?}");
        let order = split.domains.iter().find(|d| d.name == "order").unwrap();
        assert!(
            order
                .files
                .contains(&"app/Http/Controllers/OrderController.php".to_owned())
        );
        assert!(order.files.contains(&"app/Models/OrderLine.php".to_owned()));
        assert_eq!(order.routes, ["/orders"]);
        assert!(split.modularity > 0.3, "{split:#?}");

        let shared: BTreeSet<&str> = split.shared.iter().map(|s| s.name.as_str()).collect();
        assert!(shared.contains("app/Models/User.php"), "{shared:?}");
        assert!(shared.contains("user"), "{shared:?}");
        assert!(shared.contains("routes/api.php"), "{shared:?}");

        let kinds: BTreeSet<&str> = split
            .dependencies
            .iter()
            .filter(|d| d.from == "invoice" && d.to == "order")
            .map(|d| d.kind.as_str())
            .collect();
        assert_eq!(
            kinds,
            ["data", "import"].into(),
            "{:#?}",
            split.dependencies
        );
        let step = |n: &str| {
            split
                .order
                .iter()
                .position(|s| s.iter().any(|x| x == n))
                .unwrap()
        };
        assert!(step("order") < step("invoice"), "{:?}", split.order);

        let security = crate::security::Security::unavailable("trivy", "no instalado");
        let md = crate::plan::generate(
            "clinic",
            "legacy/clinic",
            "c0ffee",
            &out.report,
            &security,
            &[],
        );
        assert!(md.contains("propone 3 dominios"), "{md}");
        assert!(md.contains("núcleo compartido"), "{md}");
    }

    #[test]
    fn entity_keys() {
        assert_eq!(
            entity_key("App\\Models\\OrderItem").as_deref(),
            Some("orderitem")
        );
        assert_eq!(entity_key("order_items").as_deref(), Some("orderitem"));
        assert_eq!(entity_key("categories").as_deref(), Some("category"));
        assert_eq!(entity_key("status").as_deref(), Some("status"));
        assert_eq!(entity_key("address").as_deref(), Some("address"));
        assert_eq!(
            entity_key("AiCorpusBatches").as_deref(),
            Some("aicorpusbatch")
        );
        assert_eq!(entity_key("addresses").as_deref(), Some("address"));
        assert_eq!(entity_key("prisma.patient").as_deref(), Some("patient"));
        assert_eq!(entity_key("  "), None);
    }

    #[test]
    fn louvain_finds_two_cliques() {
        // Dos triángulos unidos por una arista.
        let e = |a, b| (a, b, 1.0);
        let edges = [
            e(0, 1),
            e(1, 2),
            e(0, 2),
            e(3, 4),
            e(4, 5),
            e(3, 5),
            e(2, 3),
        ];
        let c = louvain(6, &edges);
        assert_eq!(c[0], c[1]);
        assert_eq!(c[1], c[2]);
        assert_eq!(c[3], c[4]);
        assert_eq!(c[4], c[5]);
        assert_ne!(c[0], c[3]);
        assert!(modularity(&c, &edges) > 0.3);
    }

    #[test]
    fn tarjan_orders_dependencies_first() {
        // 0 → 1 → 2, y 3 ↔ 4 → 0.
        let g: Vec<BTreeSet<usize>> = vec![
            [1].into(),
            [2].into(),
            BTreeSet::new(),
            [4].into(),
            [3, 0].into(),
        ];
        let order = tarjan(&g);
        assert_eq!(order[0], [2]);
        assert_eq!(order[1], [1]);
        assert_eq!(order[2], [0]);
        let mut cycle = order[3].clone();
        cycle.sort();
        assert_eq!(cycle, [3, 4]);
    }
}
