// Informe de auditoría de myfactory-analyzer.
//
// Plantilla fija: todos los datos llegan en report.json y se muestran como
// texto (cadenas o raw), nunca como marcado, así nada del código analizado
// se interpreta. Se compila con: typst compile --root <carpeta> report.typ

#let data = json("report.json")
#let r = data.report
#let sec = r.at("security", default: (available: false, error: "sin datos"))

#let primary = rgb("#006cfc")
#let violet = rgb("#8b2cf5")
#let muted = luma(110)
#let sev-color(s) = (
  CRITICAL: rgb("#b91c1c"),
  HIGH: rgb("#ea580c"),
  MEDIUM: rgb("#ca8a04"),
  LOW: rgb("#2563eb"),
).at(s, default: muted)
#let sev-label(s) = (CRITICAL: "Crítica", HIGH: "Alta", MEDIUM: "Media", LOW: "Baja").at(s, default: "Desconocida")
#let style-label = (
  monolith: "Monolito",
  monolith_with_frontend: "Monolito con frontend separado",
  services: "Servicios",
  frontend_only: "Solo frontend",
  library: "Librería o scripts",
)
#let kind-label = (frontend: "Frontend", backend: "Backend", fullstack: "Full stack", gateway: "Pasarela", library: "Librería")
#let module-kind-label = (frontend: "Frontend", api: "API", service: "Servicio interno")
#let proposed = r.at("proposed_modules", default: ())

#set document(title: "Informe de auditoría: " + data.project, author: "MyFactory")
#set text(lang: "es", size: 10pt)
#set page(
  paper: "a4",
  margin: (x: 2cm, top: 2.2cm, bottom: 2.4cm),
  header: context {
    if counter(page).get().first() > 1 [
      #set text(size: 8pt, fill: muted)
      Informe de auditoría · #data.project #h(1fr) commit #raw(r.commit.slice(0, calc.min(8, r.commit.len())))
    ]
  },
  footer: context [
    #set text(size: 8pt, fill: muted)
    MyFactory · myfactory-analyzer #h(1fr) #counter(page).display("1 / 1", both: true)
  ],
)
#set heading(numbering: "1.")
#show heading.where(level: 1): it => {
  v(0.6em)
  text(fill: primary, size: 15pt, it)
  v(0.2em)
}
#set table(stroke: 0.4pt + luma(210), inset: (x: 5pt, y: 4pt))
#show table.cell.where(y: 0): set text(weight: "bold")
#show raw: set text(size: 7.5pt)

// Primeros `n` elementos de una lista.
#let first(xs, n) = xs.slice(0, calc.min(n, xs.len()))
#let small(body) = text(size: 8.5pt, body)
#let path(s) = raw(str(s))
#let loc(file, line) = raw(str(file) + if line > 0 { ":" + str(line) } else { "" })
#let stat(label, value) = box(
  width: 100%,
  inset: 8pt,
  radius: 4pt,
  stroke: 0.5pt + luma(210),
)[
  #text(size: 8pt, fill: muted, label) \
  #text(size: 16pt, weight: "bold", str(value))
]

// --- Portada -----------------------------------------------------------------

#v(3cm)
#text(size: 11pt, fill: violet, weight: "bold")[MyFactory]
#v(0.2cm)
#text(size: 26pt, weight: "bold")[Informe de auditoría]
#v(0.1cm)
#text(size: 16pt, data.project)
#v(1cm)
#grid(
  columns: (auto, 1fr),
  row-gutter: 6pt,
  column-gutter: 12pt,
  text(fill: muted)[Carpeta analizada], path(r.root + "/"),
  text(fill: muted)[Commit], path(r.commit),
  text(fill: muted)[Fecha], str(r.generated_at.slice(0, 10)),
  text(fill: muted)[Análisis], path(r.analysis_id),
)
#v(1fr)
#text(size: 8.5pt, fill: muted)[
  Análisis estático, sin ejecutar el código: lenguajes, módulos y arquitectura (manifiestos), símbolos e imports
  (tree-sitter), endpoints HTTP, código duplicado, accesibilidad básica y vulnerabilidades (Trivy: dependencias,
  secretos y configuración). Los resultados son orientativos y deben revisarse.
]
#pagebreak()

// --- Resumen -----------------------------------------------------------------

= Resumen

#let t = r.totals
#grid(
  columns: (1fr, 1fr, 1fr, 1fr),
  gutter: 8pt,
  stat("Ficheros", t.files),
  stat("Líneas", t.lines),
  stat("Endpoints", t.endpoints),
  stat("Dependencias", r.dependencies.len()),
  stat("Vulnerabilidades", sec.at("vulnerability_count", default: "—")),
  stat("Secretos", sec.at("secret_count", default: "—")),
  stat("Código duplicado", str(r.duplication.percent) + " %"),
  stat("Accesibilidad", r.accessibility.total),
)

#v(0.4em)
*Arquitectura:* #style-label.at(r.architecture.style, default: r.architecture.style). #r.architecture.summary

#let langs = r.languages.filter(l => l.programming)
*Lenguajes:* #first(langs, 6).map(l => l.name + " (" + str(l.percent) + " %)").join(", ", last: " y ")

// --- Seguridad ---------------------------------------------------------------

= Seguridad

#if not sec.available [
  No se pudo analizar la seguridad: #sec.at("error", default: "sin motivo").
] else [
  #let counts = sec.by_severity
  #grid(
    columns: (1fr, 1fr, 1fr, 1fr),
    gutter: 8pt,
    ..("CRITICAL", "HIGH", "MEDIUM", "LOW").map(s => box(
      width: 100%,
      inset: 8pt,
      radius: 4pt,
      fill: sev-color(s).lighten(88%),
    )[
      #text(size: 8pt, fill: sev-color(s), weight: "bold", sev-label(s)) \
      #text(size: 16pt, weight: "bold", str(counts.at(s, default: 0)))
    ]),
  )

  == Dependencias con vulnerabilidades (#sec.vulnerability_count)

  #if sec.vulnerabilities.len() == 0 [Ninguna conocida.] else [
    #small(table(
      columns: (auto, 1fr, auto, auto, 1.4fr),
      table.header[Gravedad][Paquete][Versión][Corregida en][Vulnerabilidad],
      ..first(sec.vulnerabilities, 80)
        .map(v => (
          text(fill: sev-color(v.severity), weight: "bold", sev-label(v.severity)),
          path(v.package),
          path(v.installed_version),
          if v.fixed_version == "" { text(fill: muted)[—] } else { path(v.fixed_version) },
          [#path(v.id) \ #text(size: 7.5pt, fill: muted, v.title)],
        ))
        .flatten(),
    ))
    #if sec.vulnerability_count > 80 [_Se muestran 80 de #sec.vulnerability_count._]
  ]

  == Secretos en el código (#sec.secret_count)

  #if sec.secrets.len() == 0 [Ninguno encontrado.] else [
    Hay que darlos por expuestos: rotarlos y sacarlos del código. El informe no incluye sus valores.
    #small(table(
      columns: (auto, 1fr, 1.2fr),
      table.header[Gravedad][Tipo][Ubicación],
      ..first(sec.secrets, 50)
        .map(s => (
          text(fill: sev-color(s.severity), weight: "bold", sev-label(s.severity)),
          s.title,
          loc(s.file, s.line),
        ))
        .flatten(),
    ))
  ]

  == Configuración (#sec.misconfiguration_count)

  #if sec.misconfigurations.len() == 0 [Sin errores de configuración.] else [
    #small(table(
      columns: (auto, 1fr, 1fr),
      table.header[Gravedad][Problema][Ubicación y solución],
      ..first(sec.misconfigurations, 50)
        .map(m => (
          text(fill: sev-color(m.severity), weight: "bold", sev-label(m.severity)),
          [#path(m.id) #m.title],
          [#loc(m.file, m.line) \ #text(size: 7.5pt, fill: muted, m.resolution)],
        ))
        .flatten(),
    ))
  ]
]

// --- Partes detectadas ------------------------------------------------------

#if proposed.len() > 0 [
  = Partes detectadas

  El análisis propone un módulo por cada parte. El nombre de cada módulo lo pone una persona al crearlo; aquí
  se identifican por su carpeta. Los datos de cada parte salen de analizar solo su carpeta.

  #small(table(
    columns: (1.4fr, auto, auto, auto, auto, auto),
    table.header[Carpeta][Módulo propuesto][Ficheros][Endpoints][Críticas y altas][Duplicado],
    ..proposed
      .map(p => {
        let sv = p.at("security", default: (available: false))
        let counts = sv.at("by_severity", default: (:))
        (
          path(p.source_path + "/"),
          module-kind-label.at(p.kind, default: p.kind),
          str(p.files),
          str(p.endpoints),
          if sv.available { str(counts.at("CRITICAL", default: 0) + counts.at("HIGH", default: 0)) } else { "—" },
          str(p.at("duplication_percent", default: 0)) + " %",
        )
      })
      .flatten(),
  ))

  #for p in proposed [
    == #raw(p.source_path + "/")

    #let sv = p.at("security", default: (available: false))
    #let counts = sv.at("by_severity", default: (:))
    #grid(
      columns: (auto, 1fr),
      row-gutter: 5pt,
      column-gutter: 12pt,
      text(fill: muted)[Módulo propuesto], module-kind-label.at(p.kind, default: p.kind),
      text(fill: muted)[Parte detectada],
      kind-label.at(p.detected_kind, default: p.detected_kind)
        + if p.detected_name != "" { " · " + p.detected_name } else { "" },
      text(fill: muted)[Frameworks], if p.frameworks.len() == 0 { "—" } else { p.frameworks.join(", ") },
      text(fill: muted)[Lenguajes], if p.languages.len() == 0 { "—" } else { first(p.languages, 4).join(", ") },
      text(fill: muted)[Tamaño],
      str(p.files) + " ficheros, " + str(p.lines) + " líneas, " + str(p.endpoints) + " endpoints",
      text(fill: muted)[Seguridad],
      if sv.available {
        (
          ("CRITICAL", "HIGH", "MEDIUM", "LOW")
            .map(s => sev-label(s) + ": " + str(counts.at(s, default: 0)))
            .join(" · ")
            + " · secretos: " + str(sv.at("secrets", default: 0))
        )
      } else { "sin análisis de vulnerabilidades" },
      text(fill: muted)[Calidad],
      str(p.at("duplication_percent", default: 0)) + " % de código duplicado · "
        + str(p.at("accessibility_issues", default: 0)) + " problemas de accesibilidad",
    )

    #let tasks = p.at("tasks", default: ())
    #if tasks.len() > 0 [
      *Tareas del plan propuesto*
      #for t in first(tasks, 40) [
        - #t
      ]
      #if tasks.len() > 40 [_Se muestran 40 de #tasks.len()._]
    ]
  ]
]

// --- Arquitectura ------------------------------------------------------------

= Arquitectura

#small(table(
  columns: (1.3fr, auto, 1.2fr, 1.2fr, auto, auto),
  table.header[Módulo][Tipo][Frameworks][Lenguajes][Ficheros][Endpoints],
  ..r.modules
    .map(m => (
      [#m.name \ #path(if m.path == "" { "/" } else { m.path })],
      kind-label.at(m.kind, default: m.kind),
      if m.frameworks.len() == 0 { "—" } else { m.frameworks.join(", ") },
      if m.languages.len() == 0 { "—" } else { first(m.languages, 3).join(", ") },
      str(m.files),
      str(m.endpoints),
    ))
    .flatten(),
))

#let a = r.architecture
#if a.route_groups.len() > 0 [
  == Grupos de rutas
  Candidatos a dominio si se divide el backend.
  #small(table(
    columns: (1fr, auto, auto),
    table.header[Prefijo][Endpoints][Ficheros],
    ..a.route_groups.map(g => (path(g.prefix), str(g.endpoints), str(g.files.len()))).flatten(),
  ))
]

*Pasarelas:* #if a.gateways.len() == 0 [ninguna detectada.] else { a.gateways.map(path).join(", ") } \
*Docker:* #a.dockerfiles.len() Dockerfile(s)#if a.compose_services.len() > 0 [; servicios de Compose: #a.compose_services.join(", ")].

#if a.frontends.len() > 0 [
  == Frontend
  #for f in a.frontends [
    - #path(if f.module == "" { "/" } else { f.module }): #(f.frameworks + f.styling).join(", ").
      #if f.on_target_stack [Ya usa React y Tailwind CSS.] else { f.notes.join(". ") + "." }
  ]
]

#if r.most_imported.len() > 0 [
  == Ficheros más importados
  #small(table(
    columns: (1fr, auto),
    table.header[Fichero][Lo importan],
    ..first(r.most_imported, 10).map(h => (path(h.file), str(h.imported_by))).flatten(),
  ))
]

// --- Endpoints ---------------------------------------------------------------

= Endpoints (#t.endpoints)

#if r.endpoints.len() == 0 [No se detectaron endpoints.] else [
  #small(table(
    columns: (auto, 1.2fr, auto, 1.3fr),
    table.header[Método][Ruta][Framework][Fichero],
    ..first(r.endpoints, 200)
      .map(e => (text(weight: "bold", e.method), path(e.route), e.framework, loc(e.file, e.line)))
      .flatten(),
  ))
  #if r.endpoints.len() > 200 [_Se muestran 200 de #r.endpoints.len()._]
]

// --- Calidad -----------------------------------------------------------------

= Código duplicado

#let d = r.duplication
#d.duplicated_lines de #d.total_lines líneas significativas (#d.percent %) repiten código anterior, en
#d.clone_count bloques de 6 líneas o más.

#if d.clones.len() > 0 [
  #small(table(
    columns: (auto, 1fr, 1fr),
    table.header[Líneas][Original][Copia],
    ..first(d.clones, 30)
      .map(c => (str(c.lines), loc(c.first.file, c.first.start_line), loc(c.second.file, c.second.start_line)))
      .flatten(),
  ))
]

= Accesibilidad

#let x = r.accessibility
#if x.files_checked == 0 [No hay plantillas ni componentes de interfaz.] else if x.total == 0 [
  Sin problemas detectados en #x.files_checked plantillas.
] else [
  #x.total problemas en #x.files_checked plantillas (comprobaciones básicas; no sustituye una auditoría con
  lector de pantalla).
  #small(table(
    columns: (1fr, auto),
    table.header[Problema][Casos],
    ..x.by_rule.pairs().map(((rule, n)) => (rule, str(n))).flatten(),
  ))
]

= Dependencias (#r.dependencies.len())

#if r.dependencies.len() == 0 [No se encontraron manifiestos de dependencias.] else [
  #small(table(
    columns: (auto, 1fr, auto, 1fr),
    table.header[Ecosistema][Paquete][Versión][Manifiesto],
    ..first(r.dependencies, 150)
      .map(dep => (
        dep.ecosystem,
        [#path(dep.name)#if dep.dev [ #text(fill: muted, size: 7pt)[dev]]],
        if dep.version == "" { "—" } else { path(dep.version) },
        path(dep.manifest),
      ))
      .flatten(),
  ))
  #if r.dependencies.len() > 150 [_Se muestran 150 de #r.dependencies.len()._]
]
