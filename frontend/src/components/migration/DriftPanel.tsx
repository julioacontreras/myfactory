// La base de datos de develop va por detrás del vocabulario del servicio:
// qué le falta, por qué, y «Poner al día», que encadena lo que haga falta
// (regenerar el código desde las reglas, validar y migrar). Cada paso mira el
// estado real antes de hacer nada, así que volver a pulsar sigue desde donde
// se quedó. Aprobar las reglas o las tareas de un plan lo hace una persona.
import { useState } from "react";
import { Link } from "react-router";

import { api, type CodePlan, type MigrationCheck } from "../../api/client";
import { Button, ErrorText } from "../ui";

type Drift = {
  missing_tables: string[];
  missing_columns: { table: string; column: string; data_type: string }[];
  type_mismatches: { table: string; column: string; expected: string; actual: string }[];
};

type StepId = "code" | "validate" | "migrate";
type StepState = "todo" | "running" | "done" | "stopped";
type Steps = Record<StepId, { state: StepState; note?: string }>;

const LABEL: Record<StepId, string> = {
  code: "Regenerar el código desde las reglas",
  validate: "Validar (crea la base de datos de develop)",
  migrate: "Migrar",
};

const sleep = (ms: number) => new Promise((r) => window.setTimeout(r, ms));
const ACTIVE_PLAN = new Set(["planning", "running", "paused"]);
const ACTIVE_VALIDATION = new Set(["queued", "running"]);

/** Espera a que el plan deje de planificar. */
async function settledPlan(plan: CodePlan): Promise<CodePlan> {
  let p = plan;
  while (p.status === "planning") {
    await sleep(3000);
    p = await api.getCodePlan(p.id);
  }
  return p;
}

export function DriftPanel({
  projectId,
  check,
  busy,
  onRecheck,
  onMigrate,
}: {
  projectId: string;
  check: MigrationCheck;
  /** Migrando o comprobando. */
  busy: boolean;
  /** Vuelve a comprobar la base de datos y devuelve el resultado. */
  onRecheck: () => Promise<MigrationCheck | null>;
  /** Migra (sin volver a preguntar). */
  onMigrate: () => Promise<void>;
}) {
  const drift = check.drift as unknown as Drift;
  const module = check.module;
  const codeLink = `/p/${projectId}/code/modules/${check.module_id}`;
  const [steps, setSteps] = useState<Steps | null>(null);
  const [running, setRunning] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [stop, setStop] = useState<React.ReactNode>(null);

  const set = (id: StepId, state: StepState, note?: string) =>
    setSteps((s) => (s ? { ...s, [id]: { state, note } } : s));

  /** Regenera `src/generated` (un plan sin cambio pedido). Devuelve si se
   * puede seguir: un plan con tareas lo revisa una persona en Code. */
  const regenerate = async (): Promise<boolean> => {
    set("code", "running");
    const { plans } = await api.listCodePlans(check.module_id);
    const busyPlan = plans.find((p) => ACTIVE_PLAN.has(p.status));
    if (busyPlan) {
      set("code", "stopped", "hay un plan en marcha");
      setStop(
        <>
          {module} ya tiene un plan en marcha: espera a que acabe en{" "}
          <Link to={codeLink} className="text-link hover:underline">
            Code
          </Link>{" "}
          y vuelve a pulsar «Poner al día».
        </>,
      );
      return false;
    }
    const plan = await settledPlan(await api.createCodePlan(check.module_id));
    if (plan.status === "failed") throw new Error(`no se pudo regenerar el código: ${plan.error}`);
    const tasks = plan.tasks.filter((t) => t.status === "proposed");
    if (tasks.length > 0) {
      set("code", "stopped", `${tasks.length} tareas para revisar`);
      setStop(
        <>
          El código de las reglas ya está regenerado, pero el plan propone {tasks.length} tareas para el resto del
          código. Revísalas y apruébalas en{" "}
          <Link to={codeLink} className="text-link hover:underline">
            Code
          </Link>
          ; cuando acaben, vuelve a pulsar «Poner al día».
        </>,
      );
      return false;
    }
    // Sin tareas: todo sale de las reglas. Aprobarlo solo lo cierra.
    if (plan.status === "proposed") await api.approveCodePlan(plan.id, []);
    set("code", "done");
    return true;
  };

  /** Valida el módulo y espera. Devuelve si compiló. */
  const validate = async (): Promise<boolean> => {
    set("validate", "running", "puede tardar unos minutos");
    let v = await api.startValidation(projectId, [check.module_id]);
    while (ACTIVE_VALIDATION.has(v.status)) {
      await sleep(5000);
      v = await api.getValidation(v.id);
    }
    const m = v.modules.find((x) => x.module === module);
    if (!m?.built) {
      set("validate", "stopped", "no compila");
      setStop(
        <>
          {module} no compila con el código regenerado. Mira el error de la validación más abajo: puedes pedir el
          arreglo a la IA desde ahí.
        </>,
      );
      return false;
    }
    set("validate", "done");
    return true;
  };

  const repair = async () => {
    setError(null);
    setStop(null);
    setRunning(true);
    const first: StepId = check.cause === "code_stale" ? "code" : "validate";
    setSteps({
      code: { state: first === "code" ? "todo" : "done", note: first === "code" ? undefined : "ya está al día" },
      validate: { state: "todo" },
      migrate: { state: "todo" },
    });
    try {
      if (first === "code" && !(await regenerate())) return;
      if (!(await validate())) return;
      const again = await onRecheck();
      if (!again || again.status === "behind") {
        set("migrate", "stopped", "la base de datos sigue sin estar al día");
        return;
      }
      set("migrate", "running");
      await onMigrate();
      set("migrate", "done");
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setRunning(false);
    }
  };

  const missing = [
    ...drift.missing_tables.map((t) => `tabla ${t}`),
    ...drift.missing_columns.map((c) => `${c.table}.${c.column} (${c.data_type})`),
  ];

  return (
    <div className="mt-3 rounded-lg border border-warn/40 bg-warn/10 px-4 py-3 text-sm">
      <p className="font-semibold text-warn">La base de datos de develop de {module} no está al día con sus reglas.</p>
      {missing.length > 0 && (
        <p className="mt-1">
          Le falta: <span className="font-mono">{missing.join(", ")}</span>. Migrar ahora fallaría.
        </p>
      )}
      {drift.type_mismatches.length > 0 && (
        <p className="mt-1">
          Con otro tipo (no se cambia solo):{" "}
          <span className="font-mono">
            {drift.type_mismatches.map((t) => `${t.table}.${t.column}: ${t.actual} → ${t.expected}`).join(", ")}
          </span>
        </p>
      )}
      <p className="mt-1 text-muted">
        {check.cause === "rules_unapproved"
          ? `Sus reglas cambiaron y no están aprobadas. Apruébalas; después «Poner al día» regenera el código, valida y migra.`
          : check.cause === "code_stale"
            ? `Su código es anterior a sus reglas. «Poner al día» lo regenera desde ellas (sin IA), valida ${module} para que su base de datos tenga las columnas nuevas y migra.`
            : `Su código está al día, pero la base de datos es de una validación anterior. «Poner al día» valida ${module} y migra.`}{" "}
        <span className="text-xs">Base de datos: {check.source}.</span>
      </p>

      <div className="mt-3 flex flex-wrap items-center gap-2">
        {check.cause === "rules_unapproved" ? (
          <Link to={codeLink}>
            <Button variant="secondary">Aprobar las reglas de {module}</Button>
          </Link>
        ) : (
          <Button disabled={busy || running} onClick={() => void repair()}>
            {running ? "Poniendo al día…" : "Poner al día"}
          </Button>
        )}
      </div>

      {steps && (
        <ol className="mt-3 space-y-1">
          {(Object.keys(LABEL) as StepId[]).map((id) => {
            const s = steps[id];
            const mark =
              s.state === "done" ? "✓" : s.state === "running" ? "…" : s.state === "stopped" ? "!" : "·";
            const color =
              s.state === "done"
                ? "text-ok"
                : s.state === "running"
                  ? "text-link"
                  : s.state === "stopped"
                    ? "text-danger"
                    : "text-muted";
            return (
              <li key={id} className={`flex gap-2 ${color}`}>
                <span className="w-4 text-center">{mark}</span>
                <span>
                  {LABEL[id]}
                  {s.note ? ` · ${s.note}` : ""}
                </span>
              </li>
            );
          })}
        </ol>
      )}
      {stop && <p className="mt-2">{stop}</p>}
      <ErrorText error={error} />
    </div>
  );
}
