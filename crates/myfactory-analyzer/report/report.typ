// Informe de auditoría de myfactory-analyzer.
//
// Plantilla fija: todos los datos llegan en report.json y se muestran como
// texto (cadenas o raw), nunca como marcado, así nada del código analizado
// se interpreta. Se compila con: typst compile --root <carpeta> report.typ

#let data = json("report.json")
#let r = data.report
#let sec = r.at("security", default: (available: false, error: "no data"))

#let primary = rgb("#006cfc")
#let violet = rgb("#8b2cf5")
#let muted = luma(110)
#let sev-color(s) = (
  CRITICAL: rgb("#b91c1c"),
  HIGH: rgb("#ea580c"),
  MEDIUM: rgb("#ca8a04"),
  LOW: rgb("#2563eb"),
).at(s, default: muted)
#let sev-label(s) = (CRITICAL: "Critical", HIGH: "High", MEDIUM: "Medium", LOW: "Low").at(s, default: "Unknown")
#let style-label = (
  monolith: "Monolith",
  monolith_with_frontend: "Monolith with a separate frontend",
  services: "Services",
  frontend_only: "Frontend only",
  library: "Library or scripts",
)
#let kind-label = (frontend: "Frontend", backend: "Backend", fullstack: "Full stack", gateway: "Gateway", library: "Library")
#let module-kind-label = (frontend: "Frontend", api: "API", service: "Internal service")
#let proposed = r.at("proposed_modules", default: ())

#set document(title: "Audit report: " + data.project, author: "MyFactory")
#set text(lang: "en", size: 10pt)
#set page(
  paper: "a4",
  margin: (x: 2cm, top: 2.2cm, bottom: 2.4cm),
  header: context {
    if counter(page).get().first() > 1 [
      #set text(size: 8pt, fill: muted)
      Audit report · #data.project #h(1fr) commit #raw(r.commit.slice(0, calc.min(8, r.commit.len())))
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
#text(size: 26pt, weight: "bold")[Audit report]
#v(0.1cm)
#text(size: 16pt, data.project)
#v(1cm)
#grid(
  columns: (auto, 1fr),
  row-gutter: 6pt,
  column-gutter: 12pt,
  text(fill: muted)[Analyzed folder], path(r.root + "/"),
  text(fill: muted)[Commit], path(r.commit),
  text(fill: muted)[Date], str(r.generated_at.slice(0, 10)),
  text(fill: muted)[Analysis], path(r.analysis_id),
)
#v(1fr)
#text(size: 8.5pt, fill: muted)[
  Static analysis, without running the code: languages, modules and architecture (manifests), symbols and imports
  (tree-sitter), HTTP endpoints, duplicated code, basic accessibility and vulnerabilities (Trivy: dependencies,
  secrets and configuration). The results are indicative and must be reviewed.
]
#pagebreak()

// --- Summary -----------------------------------------------------------------

= Summary

#let t = r.totals
#grid(
  columns: (1fr, 1fr, 1fr, 1fr),
  gutter: 8pt,
  stat("Files", t.files),
  stat("Lines", t.lines),
  stat("Endpoints", t.endpoints),
  stat("Dependencies", r.dependencies.len()),
  stat("Vulnerabilities", sec.at("vulnerability_count", default: "—")),
  stat("Secrets", sec.at("secret_count", default: "—")),
  stat("Duplicated code", str(r.duplication.percent) + " %"),
  stat("Accessibility", r.accessibility.total),
)

#v(0.4em)
*Architecture:* #style-label.at(r.architecture.style, default: r.architecture.style). #r.architecture.summary

#let langs = r.languages.filter(l => l.programming)
*Languages:* #first(langs, 6).map(l => l.name + " (" + str(l.percent) + " %)").join(", ", last: " and ")

// --- Security ---------------------------------------------------------------

= Security

#if not sec.available [
  Security could not be analyzed: #sec.at("error", default: "no reason").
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

  == Dependencies with vulnerabilities (#sec.vulnerability_count)

  #if sec.vulnerabilities.len() == 0 [None known.] else [
    #small(table(
      columns: (auto, 1fr, auto, auto, 1.4fr),
      table.header[Severity][Package][Version][Fixed in][Vulnerability],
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
    #if sec.vulnerability_count > 80 [_Showing 80 of #sec.vulnerability_count._]
  ]

  == Secrets in the code (#sec.secret_count)

  #if sec.secrets.len() == 0 [None found.] else [
    Treat them as exposed: rotate them and remove them from the code. The report does not include their values.
    #small(table(
      columns: (auto, 1fr, 1.2fr),
      table.header[Severity][Type][Location],
      ..first(sec.secrets, 50)
        .map(s => (
          text(fill: sev-color(s.severity), weight: "bold", sev-label(s.severity)),
          s.title,
          loc(s.file, s.line),
        ))
        .flatten(),
    ))
  ]

  == Configuration (#sec.misconfiguration_count)

  #if sec.misconfigurations.len() == 0 [No configuration errors.] else [
    #small(table(
      columns: (auto, 1fr, 1fr),
      table.header[Severity][Problem][Location and fix],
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

// --- Detected parts ------------------------------------------------------

#if proposed.len() > 0 [
  = Detected parts

  The analysis proposes one module per part. A person names each module when creating it; here they are
  identified by their folder. The data of each part comes from analyzing only its folder.

  #small(table(
    columns: (1.4fr, auto, auto, auto, auto, auto),
    table.header[Folder][Proposed module][Files][Endpoints][Critical and high][Duplicated],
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
      text(fill: muted)[Proposed module], module-kind-label.at(p.kind, default: p.kind),
      text(fill: muted)[Detected part],
      kind-label.at(p.detected_kind, default: p.detected_kind)
        + if p.detected_name != "" { " · " + p.detected_name } else { "" },
      text(fill: muted)[Frameworks], if p.frameworks.len() == 0 { "—" } else { p.frameworks.join(", ") },
      text(fill: muted)[Languages], if p.languages.len() == 0 { "—" } else { first(p.languages, 4).join(", ") },
      text(fill: muted)[Size],
      str(p.files) + " files, " + str(p.lines) + " lines, " + str(p.endpoints) + " endpoints",
      text(fill: muted)[Security],
      if sv.available {
        (
          ("CRITICAL", "HIGH", "MEDIUM", "LOW")
            .map(s => sev-label(s) + ": " + str(counts.at(s, default: 0)))
            .join(" · ")
            + " · secrets: " + str(sv.at("secrets", default: 0))
        )
      } else { "no vulnerability analysis" },
      text(fill: muted)[Quality],
      str(p.at("duplication_percent", default: 0)) + " % duplicated code · "
        + str(p.at("accessibility_issues", default: 0)) + " accessibility issues",
    )

    #let tasks = p.at("tasks", default: ())
    #if tasks.len() > 0 [
      *Tasks of the proposed plan*
      #for t in first(tasks, 40) [
        - #t
      ]
      #if tasks.len() > 40 [_Showing 40 of #tasks.len()._]
    ]
  ]
]

// --- Architecture ------------------------------------------------------------

= Architecture

#small(table(
  columns: (1.3fr, auto, 1.2fr, 1.2fr, auto, auto),
  table.header[Module][Type][Frameworks][Languages][Files][Endpoints],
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
  == Route groups
  Domain candidates if the backend is split.
  #small(table(
    columns: (1fr, auto, auto),
    table.header[Prefix][Endpoints][Files],
    ..a.route_groups.map(g => (path(g.prefix), str(g.endpoints), str(g.files.len()))).flatten(),
  ))
]

*Gateways:* #if a.gateways.len() == 0 [none detected.] else { a.gateways.map(path).join(", ") } \
*Docker:* #a.dockerfiles.len() Dockerfile(s)#if a.compose_services.len() > 0 [; Compose services: #a.compose_services.join(", ")].

#if a.frontends.len() > 0 [
  == Frontend
  #for f in a.frontends [
    - #path(if f.module == "" { "/" } else { f.module }): #(f.frameworks + f.styling).join(", ").
      #if f.on_target_stack [Already uses React and Tailwind CSS.] else { f.notes.join(". ") + "." }
  ]
]

#if r.most_imported.len() > 0 [
  == Most imported files
  #small(table(
    columns: (1fr, auto),
    table.header[File][Imported by],
    ..first(r.most_imported, 10).map(h => (path(h.file), str(h.imported_by))).flatten(),
  ))
]

// --- Endpoints ---------------------------------------------------------------

= Endpoints (#t.endpoints)

#if r.endpoints.len() == 0 [No endpoints detected.] else [
  #small(table(
    columns: (auto, 1.2fr, auto, 1.3fr),
    table.header[Method][Route][Framework][File],
    ..first(r.endpoints, 200)
      .map(e => (text(weight: "bold", e.method), path(e.route), e.framework, loc(e.file, e.line)))
      .flatten(),
  ))
  #if r.endpoints.len() > 200 [_Showing 200 of #r.endpoints.len()._]
]

// --- Quality -----------------------------------------------------------------

= Duplicated code

#let d = r.duplication
#d.duplicated_lines of #d.total_lines significant lines (#d.percent %) repeat earlier code, in
#d.clone_count blocks of 6 lines or more.

#if d.clones.len() > 0 [
  #small(table(
    columns: (auto, 1fr, 1fr),
    table.header[Lines][Original][Copy],
    ..first(d.clones, 30)
      .map(c => (str(c.lines), loc(c.first.file, c.first.start_line), loc(c.second.file, c.second.start_line)))
      .flatten(),
  ))
]

= Accessibility

#let x = r.accessibility
#if x.files_checked == 0 [There are no templates or UI components.] else if x.total == 0 [
  No issues detected in #x.files_checked templates.
] else [
  #x.total issues in #x.files_checked templates (basic checks; not a substitute for an audit with a
  screen reader).
  #small(table(
    columns: (1fr, auto),
    table.header[Problem][Cases],
    ..x.by_rule.pairs().map(((rule, n)) => (rule, str(n))).flatten(),
  ))
]

= Dependencies (#r.dependencies.len())

#if r.dependencies.len() == 0 [No dependency manifests found.] else [
  #small(table(
    columns: (auto, 1fr, auto, 1fr),
    table.header[Ecosystem][Package][Version][Manifest],
    ..first(r.dependencies, 150)
      .map(dep => (
        dep.ecosystem,
        [#path(dep.name)#if dep.dev [ #text(fill: muted, size: 7pt)[dev]]],
        if dep.version == "" { "—" } else { path(dep.version) },
        path(dep.manifest),
      ))
      .flatten(),
  ))
  #if r.dependencies.len() > 150 [_Showing 150 of #r.dependencies.len()._]
]
