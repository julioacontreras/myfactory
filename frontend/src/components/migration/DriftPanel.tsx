// The develop database is behind the service vocabulary: what it is missing,
// why, and "Bring up to date", which chains whatever is needed (regenerate
// the code from the rules, validate and migrate). Each step checks the real
// state before doing anything, so pressing it again resumes where it left
// off. Approving the rules or a plan's tasks is done by a person.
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
  code: "Regenerate the code from the rules",
  validate: "Validate (creates the develop database)",
  migrate: "Migrate",
};

const sleep = (ms: number) => new Promise((r) => window.setTimeout(r, ms));
const ACTIVE_PLAN = new Set(["planning", "running", "paused"]);
const ACTIVE_VALIDATION = new Set(["queued", "running"]);

/** Waits until the plan stops planning. */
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
  /** Migrating or checking. */
  busy: boolean;
  /** Checks the database again and returns the result. */
  onRecheck: () => Promise<MigrationCheck | null>;
  /** Migrates (without asking again). */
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

  /** Regenerates `src/generated` (a plan with no requested change). Returns
   * whether it can go on: a plan with tasks is reviewed by a person in Code. */
  const regenerate = async (): Promise<boolean> => {
    set("code", "running");
    const { plans } = await api.listCodePlans(check.module_id);
    const busyPlan = plans.find((p) => ACTIVE_PLAN.has(p.status));
    if (busyPlan) {
      set("code", "stopped", "a plan is running");
      setStop(
        <>
          {module} already has a plan running: wait for it to finish in{" "}
          <Link to={codeLink} className="text-link hover:underline">
            Code
          </Link>{" "}
          and press "Bring up to date" again.
        </>,
      );
      return false;
    }
    const plan = await settledPlan(await api.createCodePlan(check.module_id));
    if (plan.status === "failed") throw new Error(`could not regenerate the code: ${plan.error}`);
    const tasks = plan.tasks.filter((t) => t.status === "proposed");
    if (tasks.length > 0) {
      set("code", "stopped", `${tasks.length} task${tasks.length === 1 ? "" : "s"} to review`);
      setStop(
        <>
          The code from the rules is regenerated, but the plan proposes {tasks.length} task
          {tasks.length === 1 ? "" : "s"} for the rest of the code. Review and approve them in{" "}
          <Link to={codeLink} className="text-link hover:underline">
            Code
          </Link>
          ; when they finish, press "Bring up to date" again.
        </>,
      );
      return false;
    }
    // No tasks: everything comes from the rules. Approving it just closes it.
    if (plan.status === "proposed") await api.approveCodePlan(plan.id, []);
    set("code", "done");
    return true;
  };

  /** Validates the module and waits. Returns whether it built. */
  const validate = async (): Promise<boolean> => {
    set("validate", "running", "may take a few minutes");
    let v = await api.startValidation(projectId, [check.module_id]);
    while (ACTIVE_VALIDATION.has(v.status)) {
      await sleep(5000);
      v = await api.getValidation(v.id);
    }
    const m = v.modules.find((x) => x.module === module);
    if (!m?.built) {
      set("validate", "stopped", "does not build");
      setStop(
        <>
          {module} does not build with the regenerated code. See the validation error below: you can ask the AI
          to fix it from there.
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
      code: { state: first === "code" ? "todo" : "done", note: first === "code" ? undefined : "already up to date" },
      validate: { state: "todo" },
      migrate: { state: "todo" },
    });
    try {
      if (first === "code" && !(await regenerate())) return;
      if (!(await validate())) return;
      const again = await onRecheck();
      if (!again || again.status === "behind") {
        set("migrate", "stopped", "the database is still not up to date");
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
    ...drift.missing_tables.map((t) => `table ${t}`),
    ...drift.missing_columns.map((c) => `${c.table}.${c.column} (${c.data_type})`),
  ];

  return (
    <div className="mt-3 rounded-lg border border-warn/40 bg-warn/10 px-4 py-3 text-sm">
      <p className="font-semibold text-warn">The develop database of {module} is not up to date with its rules.</p>
      {missing.length > 0 && (
        <p className="mt-1">
          Missing: <span className="font-mono">{missing.join(", ")}</span>. Migrating now would fail.
        </p>
      )}
      {drift.type_mismatches.length > 0 && (
        <p className="mt-1">
          With a different type (not changed automatically):{" "}
          <span className="font-mono">
            {drift.type_mismatches.map((t) => `${t.table}.${t.column}: ${t.actual} → ${t.expected}`).join(", ")}
          </span>
        </p>
      )}
      <p className="mt-1 text-muted">
        {check.cause === "rules_unapproved"
          ? `Its rules changed and are not approved. Approve them; then "Bring up to date" regenerates the code, validates and migrates.`
          : check.cause === "code_stale"
            ? `Its code is older than its rules. "Bring up to date" regenerates it from them (no AI), validates ${module} so its database gets the new columns, and migrates.`
            : `Its code is up to date, but the database is from an earlier validation. "Bring up to date" validates ${module} and migrates.`}{" "}
        <span className="text-xs">Database: {check.source}.</span>
      </p>

      <div className="mt-3 flex flex-wrap items-center gap-2">
        {check.cause === "rules_unapproved" ? (
          <Link to={codeLink}>
            <Button variant="secondary">Approve the rules of {module}</Button>
          </Link>
        ) : (
          <Button disabled={busy || running} onClick={() => void repair()}>
            {running ? "Bringing up to date…" : "Bring up to date"}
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
