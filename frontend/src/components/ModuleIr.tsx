// El modelo genérico del módulo (la IR): lo que queda del legacy después de
// convertirlo a reglas genéricas y tiparlas, independiente de cualquier
// lenguaje. De aquí sale el código (Rust hoy). Muestra el recorrido entero
// (legacy → hechos → reglas → IR → código) y el detalle de la IR, con el
// origen en el legacy de cada elemento.
import { useCallback, useEffect, useState, type ReactNode } from "react";

import { api, type ModuleIr } from "../api/client";
import { Card, ErrorText } from "./ui";

type Obj = Record<string, unknown>;
const obj = (v: unknown): Obj =>
  v && typeof v === "object" && !Array.isArray(v) ? (v as Obj) : {};
const arr = (v: unknown): unknown[] => (Array.isArray(v) ? v : []);
const str = (v: unknown): string =>
  typeof v === "string" ? v : v == null ? "" : String(v);
const num = (v: unknown): number => (typeof v === "number" ? v : 0);

type Field = { name: string; type: string; optional: boolean };
const fields = (v: unknown): Field[] =>
  arr(v).map((f) => ({
    name: str(obj(f).name),
    type: str(obj(f).type),
    optional: obj(f).optional === true,
  }));
const fieldText = (fs: Field[]) =>
  fs.map((f) => `${f.name}${f.optional ? "?" : ""}: ${f.type}`).join(", ");

/** Una etapa del recorrido. */
function Stage({
  title,
  children,
  empty,
}: {
  title: string;
  children: ReactNode;
  empty?: boolean;
}) {
  return (
    <div
      className={`min-w-36 flex-1 rounded-lg border p-3 ${empty ? "border-line/50 opacity-60" : "border-line"}`}
    >
      <p className="text-xs font-semibold uppercase tracking-wide text-muted">
        {title}
      </p>
      <div className="mt-1 space-y-0.5 text-sm">{children}</div>
    </div>
  );
}

const Arrow = () => (
  <span className="hidden self-center text-muted sm:inline">→</span>
);

function Origin({ origin }: { origin: unknown }) {
  const o = str(origin);
  return o ? (
    <span className="ml-2 font-mono text-xs text-muted">{o}</span>
  ) : null;
}

function Section({
  title,
  count,
  children,
}: {
  title: string;
  count: number;
  children: ReactNode;
}) {
  if (count === 0) return null;
  return (
    <details className="mt-3">
      <summary className="cursor-pointer text-sm font-semibold">
        {title} <span className="font-normal text-muted">({count})</span>
      </summary>
      <div className="mt-2">{children}</div>
    </details>
  );
}

export function ModuleIrCard({
  moduleId,
  refreshKey,
}: {
  moduleId: string;
  refreshKey: number;
}) {
  const [data, setData] = useState<ModuleIr | null>(null);
  const [error, setError] = useState<string | null>(null);
  const load = useCallback(
    async () => setData(await api.getModuleIr(moduleId)),
    [moduleId],
  );
  useEffect(() => {
    load().catch((e: Error) => setError(e.message));
  }, [load, refreshKey]);

  const p = obj(data?.pipeline);
  const legacy = obj(p.legacy);
  const facts = obj(p.facts);
  const rules = obj(p.rules);
  const irCounts = p.ir ? obj(p.ir) : null;
  const code = obj(p.code);
  const ir = data?.ir ? obj(data.ir) : null;
  const ruleCounts = obj(rules.counts);
  const languages = arr(legacy.languages)
    .map((l) => str(obj(l).name))
    .filter(Boolean)
    .slice(0, 3);

  return (
    <Card title="Modelo genérico (IR)">
      <p className="text-sm text-muted">
        El legacy convertido a un modelo genérico, sin lenguaje: sus reglas
        (rules/v1) ya tipadas y comprobadas. De aquí sale el código del módulo
        sin LLM; el LLM solo escribe lo que la IR no dice (los pasos{" "}
        <span className="font-mono">call</span> y las operaciones sin flujo).
      </p>
      <ErrorText error={error} />
      {data && (
        <div className="mt-4 flex flex-col gap-2 sm:flex-row sm:flex-wrap">
          <Stage title="Legacy" empty={!legacy.source}>
            {legacy.source ? (
              <>
                <p className="font-mono text-xs">{str(legacy.source)}/</p>
                {languages.length > 0 && <p>{languages.join(", ")}</p>}
                <p className="text-muted">
                  {num(legacy.files)} ficheros · {num(legacy.endpoints)}{" "}
                  endpoints
                </p>
              </>
            ) : (
              <p className="text-muted">Módulo nuevo: sale de su plan.</p>
            )}
          </Stage>
          <Arrow />
          <Stage title="Hechos (AST)" empty={!facts.logic}>
            {facts.logic ? (
              <>
                <p>{num(facts.logic)} de lógica</p>
                <p className="text-muted">
                  {num(facts.covered)} en reglas ({num(facts.percent)} %)
                </p>
              </>
            ) : (
              <p className="text-muted">—</p>
            )}
          </Stage>
          <Arrow />
          <Stage
            title="Reglas (rules/v1)"
            empty={arr(rules.files).length === 0}
          >
            {arr(rules.files).length > 0 ? (
              <>
                <p>
                  {num(ruleCounts.terms)} términos ·{" "}
                  {num(ruleCounts.operations)} operaciones
                </p>
                <p>
                  {num(ruleCounts.rules)} reglas · {num(ruleCounts.decisions)}{" "}
                  decisiones
                </p>
                <p className={rules.approved ? "text-ok" : "text-warn"}>
                  {rules.approved ? "Aprobadas" : "Sin aprobar"}
                </p>
              </>
            ) : (
              <p className="text-muted">Todavía no hay.</p>
            )}
          </Stage>
          <Arrow />
          <Stage title="IR (tipada)" empty={!irCounts}>
            {irCounts ? (
              <>
                <p>
                  {num(irCounts.types)} tipos · {num(irCounts.enums)} enums
                </p>
                <p>
                  {num(irCounts.operations)} operaciones,{" "}
                  {num(irCounts.generated)} enteras
                </p>
                <p className="text-muted">
                  {num(irCounts.tests)} casos de prueba
                </p>
              </>
            ) : (
              <p
                className={
                  data.problems.length > 0 ? "text-danger" : "text-muted"
                }
              >
                {data.problems.length > 0 ? "No pasa los tipos" : "—"}
              </p>
            )}
          </Stage>
          <Arrow />
          <Stage
            title="Código"
            empty={
              arr(code.generated).length + arr(code.hand_written).length === 0
            }
          >
            {code.from_ir === false && arr(code.hand_written).length > 0 ? (
              <>
                <p>{arr(code.hand_written).length} ficheros escritos</p>
                <p className="text-muted">
                  Un frontend no sale de la IR: lo escriben los programadores.
                </p>
              </>
            ) : arr(code.generated).length > 0 ? (
              <>
                <p>{arr(code.generated).length} ficheros generados</p>
                <p className="text-muted">
                  {arr(code.hand_written).length} escritos a mano
                </p>
              </>
            ) : (
              <p className="text-muted">Sin generar.</p>
            )}
          </Stage>
        </div>
      )}

      {data && data.problems.length > 0 && (
        <ul className="mt-3 space-y-1">
          {data.problems.slice(0, 10).map((pr) => (
            <li
              key={pr}
              className="rounded border border-danger/30 bg-danger/10 px-2 py-1 text-xs text-danger"
            >
              {pr}
            </li>
          ))}
        </ul>
      )}

      {ir && (
        <>
          <Section title="Tipos" count={arr(ir.types).length}>
            <ul className="space-y-1 text-sm">
              {arr(ir.types).map((t) => {
                const o = obj(t);
                return (
                  <li key={str(o.name)}>
                    <span className="font-mono font-semibold">
                      {str(o.name)}
                    </span>
                    <span className="ml-2 font-mono text-xs text-muted">{`{ ${fieldText(fields(o.fields))} }`}</span>
                    <Origin origin={o.origin} />
                  </li>
                );
              })}
              {arr(ir.enums).map((e) => (
                <li key={str(obj(e).name)}>
                  <span className="font-mono font-semibold">
                    {str(obj(e).name)}
                  </span>
                  <span className="ml-2 font-mono text-xs text-muted">
                    {arr(obj(e).values).map(str).join(" | ")}
                  </span>
                </li>
              ))}
            </ul>
          </Section>

          <Section title="Operaciones" count={arr(ir.operations).length}>
            <ul className="space-y-3 text-sm">
              {arr(ir.operations).map((op) => {
                const o = obj(op);
                const flow = o.flow ? obj(o.flow) : null;
                return (
                  <li key={str(o.id)}>
                    <p>
                      <span className="font-mono font-semibold">
                        {str(o.id)}
                      </span>
                      <span className="font-mono text-xs text-muted">
                        ({fieldText(fields(o.input))}) →{" "}
                        {`{ ${fieldText(fields(o.output))} }`}
                      </span>
                      {o.http ? (
                        <span className="ml-2 font-mono text-xs">
                          {str(o.http)}
                        </span>
                      ) : null}
                      <span
                        className={`ml-2 rounded px-1.5 py-0.5 text-xs ${o.generated ? "bg-ok/15 text-ok" : flow ? "bg-primary/15 text-link" : "bg-elevated text-muted"}`}
                      >
                        {o.generated
                          ? "código entero desde la IR"
                          : flow
                            ? "con pasos call"
                            : "sin flujo: a mano"}
                      </span>
                      <Origin origin={o.origin} />
                    </p>
                    {arr(o.errors).length > 0 && (
                      <p className="text-xs text-muted">
                        errores:{" "}
                        {arr(o.errors)
                          .map(
                            (e) =>
                              `${str(obj(e).id)}${obj(e).status ? ` (${num(obj(e).status)})` : ""}`,
                          )
                          .join(", ")}
                      </p>
                    )}
                    {flow && (
                      <pre className="mt-1 overflow-x-auto rounded border border-line bg-bg p-2 font-mono text-xs leading-relaxed">
                        {arr(flow.steps)
                          .map((s, i) => `${i + 1}. ${str(s)}`)
                          .join("\n")}
                      </pre>
                    )}
                  </li>
                );
              })}
            </ul>
          </Section>

          <Section title="Reglas" count={arr(ir.rules).length}>
            <ul className="space-y-2 text-sm">
              {arr(ir.rules).map((r) => {
                const o = obj(r);
                return (
                  <li key={str(o.id)}>
                    <span className="font-mono font-semibold">{str(o.id)}</span>
                    <span className="ml-2 text-xs text-muted">
                      {str(o.kind)}
                    </span>
                    <Origin origin={o.origin} />
                    <p>{str(o.statement)}</p>
                    {str(o.expr) && (
                      <code className="mt-1 block rounded bg-elevated px-2 py-1 text-xs">
                        {str(o.function)}: {str(o.expr)}{" "}
                        <span className="text-muted">: {str(o.type)}</span>
                      </code>
                    )}
                  </li>
                );
              })}
            </ul>
          </Section>

          <Section title="Decisiones" count={arr(ir.decisions).length}>
            <ul className="space-y-2 text-sm">
              {arr(ir.decisions).map((d) => {
                const o = obj(d);
                return (
                  <li key={str(o.id)}>
                    <span className="font-mono font-semibold">{str(o.id)}</span>{" "}
                    {str(o.name)}
                    <span className="ml-2 text-xs text-muted">
                      {str(o.hit_policy)} · {num(o.rows)} filas
                    </span>
                    <Origin origin={o.origin} />
                    <p className="font-mono text-xs text-muted">
                      {arr(o.inputs)
                        .map((i) => `${str(obj(i).expr)}: ${str(obj(i).type)}`)
                        .join(", ")}{" "}
                      → {fieldText(fields(o.outputs))}
                    </p>
                  </li>
                );
              })}
            </ul>
          </Section>

          <Section title="Errores de negocio" count={arr(ir.errors).length}>
            <ul className="space-y-1 text-sm">
              {arr(ir.errors).map((e) => {
                const o = obj(e);
                return (
                  <li key={str(o.id)}>
                    <span className="font-mono">{str(o.id)}</span>
                    {o.status ? (
                      <span className="ml-2 text-xs">HTTP {num(o.status)}</span>
                    ) : null}
                    <span className="ml-2 text-xs text-muted">
                      {str(o.description)}
                    </span>
                  </li>
                );
              })}
            </ul>
          </Section>
        </>
      )}
    </Card>
  );
}
