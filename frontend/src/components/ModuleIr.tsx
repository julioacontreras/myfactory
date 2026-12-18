// The module's generic model (the IR): what remains of legacy after turning it
// into generic, typed rules, independent of any language. The code (Rust
// today) comes from here. Shows the whole pipeline (legacy → facts → rules →
// IR → code) and the IR details, with each element's origin in legacy.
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

/** One stage of the pipeline. */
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
    <Card title="Generic model (IR)">
      <p className="text-sm text-muted">
        Legacy turned into a generic, language-free model: its rules (rules/v1)
        typed and checked. The module's code comes from here without an LLM;
        the LLM only writes what the IR does not say (the{" "}
        <span className="font-mono">call</span> steps and operations without a flow).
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
                  {num(legacy.files)} files · {num(legacy.endpoints)}{" "}
                  endpoints
                </p>
              </>
            ) : (
              <p className="text-muted">New module: it comes from its plan.</p>
            )}
          </Stage>
          <Arrow />
          <Stage title="Facts (AST)" empty={!facts.logic}>
            {facts.logic ? (
              <>
                <p>{num(facts.logic)} logic</p>
                <p className="text-muted">
                  {num(facts.covered)} in rules ({num(facts.percent)} %)
                </p>
              </>
            ) : (
              <p className="text-muted">—</p>
            )}
          </Stage>
          <Arrow />
          <Stage
            title="Rules (rules/v1)"
            empty={arr(rules.files).length === 0}
          >
            {arr(rules.files).length > 0 ? (
              <>
                <p>
                  {num(ruleCounts.terms)} terms ·{" "}
                  {num(ruleCounts.operations)} operations
                </p>
                <p>
                  {num(ruleCounts.rules)} rules · {num(ruleCounts.decisions)}{" "}
                  decisions
                </p>
                <p className={rules.approved ? "text-ok" : "text-warn"}>
                  {rules.approved ? "Approved" : "Not approved"}
                </p>
              </>
            ) : (
              <p className="text-muted">None yet.</p>
            )}
          </Stage>
          <Arrow />
          <Stage title="IR (typed)" empty={!irCounts}>
            {irCounts ? (
              <>
                <p>
                  {num(irCounts.types)} types · {num(irCounts.enums)} enums
                </p>
                <p>
                  {num(irCounts.operations)} operations,{" "}
                  {num(irCounts.generated)} complete
                </p>
                <p className="text-muted">
                  {num(irCounts.tests)} test cases
                </p>
              </>
            ) : (
              <p
                className={
                  data.problems.length > 0 ? "text-danger" : "text-muted"
                }
              >
                {data.problems.length > 0 ? "Fails type checking" : "—"}
              </p>
            )}
          </Stage>
          <Arrow />
          <Stage
            title="Code"
            empty={
              arr(code.generated).length + arr(code.hand_written).length === 0
            }
          >
            {code.from_ir === false && arr(code.hand_written).length > 0 ? (
              <>
                <p>{arr(code.hand_written).length} files written</p>
                <p className="text-muted">
                  A frontend does not come from the IR: the coders write it.
                </p>
              </>
            ) : arr(code.generated).length > 0 ? (
              <>
                <p>{arr(code.generated).length} files generated</p>
                <p className="text-muted">
                  {arr(code.hand_written).length} hand-written
                </p>
              </>
            ) : (
              <p className="text-muted">Not generated.</p>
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
          <Section title="Types" count={arr(ir.types).length}>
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

          <Section title="Operations" count={arr(ir.operations).length}>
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
                          ? "full code from the IR"
                          : flow
                            ? "with call steps"
                            : "no flow: by hand"}
                      </span>
                      <Origin origin={o.origin} />
                    </p>
                    {arr(o.errors).length > 0 && (
                      <p className="text-xs text-muted">
                        errors:{" "}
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

          <Section title="Rules" count={arr(ir.rules).length}>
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

          <Section title="Decisions" count={arr(ir.decisions).length}>
            <ul className="space-y-2 text-sm">
              {arr(ir.decisions).map((d) => {
                const o = obj(d);
                return (
                  <li key={str(o.id)}>
                    <span className="font-mono font-semibold">{str(o.id)}</span>{" "}
                    {str(o.name)}
                    <span className="ml-2 text-xs text-muted">
                      {str(o.hit_policy)} · {num(o.rows)} rows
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

          <Section title="Business errors" count={arr(ir.errors).length}>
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
