// Own models: what the Models page computes from the myfactory-distill
// metrics, without depending on React.

/** Benchmark summary of a version (what `metrics.benchmark` stores). */
export type Benchmark = {
  cases: number;
  /** Cases that do not leave the `NotImplemented`. `null` in older evaluations. */
  implemented: number | null;
  compiled: number;
  tests_passed: number;
  rules_tested: number;
  passed: number;
  latency_ms_avg: number;
};

export function benchmarkOf(metrics: unknown): Benchmark | null {
  const b = (metrics as { benchmark?: Partial<Benchmark> } | null)?.benchmark;
  if (!b || typeof b.cases !== "number") return null;
  return {
    cases: b.cases,
    implemented: typeof b.implemented === "number" ? b.implemented : null,
    compiled: b.compiled ?? 0,
    tests_passed: b.tests_passed ?? 0,
    rules_tested: b.rules_tested ?? 0,
    passed: b.passed ?? 0,
    latency_ms_avg: b.latency_ms_avg ?? 0,
  };
}

/** "12 of 20 pass (60 %) · 14 implement · 18 compile · 1.2 s per case". */
export function benchmarkText(metrics: unknown): string {
  const b = benchmarkOf(metrics);
  if (!b) return "";
  if (b.cases === 0) return "no benchmark cases";
  const pct = Math.round((b.passed / b.cases) * 100);
  const secs = (b.latency_ms_avg / 1000).toFixed(1);
  const impl = b.implemented === null ? "" : ` · ${b.implemented} implement`;
  return `${b.passed} of ${b.cases} pass (${pct} %)${impl} · ${b.compiled} compile · ${secs} s per case`;
}

/** A point of the evolution chart: a version with a benchmark. */
export type EvolutionPoint = {
  version: string;
  trained: boolean;
  active: boolean;
  cases: number;
  passed: number;
  compiled: number;
  /** Percentages over the benchmark cases (0–100). */
  passedPct: number;
  compiledPct: number;
};

/** Versions with a benchmark, oldest to newest. Those that were never
 * evaluated (failed, in progress) have no point. */
export function evolutionOf(
  versions: { version: string; status: string; trained: boolean; metrics: unknown }[],
): EvolutionPoint[] {
  return versions
    .flatMap((v) => {
      const b = benchmarkOf(v.metrics);
      if (!b || b.cases === 0) return [];
      return [
        {
          version: v.version,
          trained: v.trained,
          active: v.status === "active",
          cases: b.cases,
          passed: b.passed,
          compiled: b.compiled,
          passedPct: (b.passed / b.cases) * 100,
          compiledPct: (b.compiled / b.cases) * 100,
        },
      ];
    })
    .sort((a, b) => a.version.localeCompare(b.version));
}

/** Training and validation loss, if any. */
export function lossText(metrics: unknown): string {
  const t = (metrics as { train?: { train_loss?: number; valid_loss?: number } } | null)?.train;
  if (!t) return "";
  const parts = [];
  if (typeof t.train_loss === "number") parts.push(`train ${t.train_loss.toFixed(3)}`);
  if (typeof t.valid_loss === "number") parts.push(`valid ${t.valid_loss.toFixed(3)}`);
  return parts.join(" · ");
}

/** Count of a key in a list of counts. */
export function countOf(counts: { key: string; count: number }[], key: string): number {
  return counts.find((c) => c.key === key)?.count ?? 0;
}

/** Can be activated: evaluated or retired (roll back). */
export const canActivate = (status: string) => status === "evaluated" || status === "retired";

export const VERSION_STATUS_LABEL: Record<string, string> = {
  training: "Training",
  evaluating: "Evaluating",
  evaluated: "Evaluated",
  active: "Active",
  retired: "Retired",
  failed: "Failed",
};

export const ORIGIN_LABEL: Record<string, string> = {
  teacher: "Claude",
  student: "Student",
  teacher_correction: "Claude corrects the Student",
};

export const EXAMPLE_STATUS_LABEL: Record<string, string> = {
  candidate: "Candidate",
  approved: "Approved",
  quarantined: "Quarantined",
  rejected: "Rejected",
};

/** The project's distill settings (off if missing). */
export function distillSettings(effective: unknown): { collect: boolean; use_student: boolean; supervise: boolean } {
  const d = (effective as { distill?: { collect?: boolean; use_student?: boolean; supervise?: boolean } } | null)
    ?.distill;
  // Supervised unless turned off.
  return { collect: d?.collect === true, use_student: d?.use_student === true, supervise: d?.supervise !== false };
}

/** The minimum of a task needed to split it between the Teacher and the Student. */
type TaskModel = { status: string; profile: string; model: string; student_tried?: boolean };

export type ModelShare = {
  /** Tasks that already have a model (running or finished). */
  total: number;
  student: number;
  /** The Student tried it and Claude finished it after escalating the profile. */
  escalated: number;
  teacher: number;
  /** The same, only for integrated ones. */
  integrated: number;
  integratedByStudent: number;
  /** Models and how many tasks each one has, most to fewest. */
  models: { model: string; student: boolean; count: number }[];
};

/** Split of a plan's tasks between the Student (local profile) and Claude. */
export function modelShare(tasks: TaskModel[]): ModelShare {
  const started = tasks.filter((t) => t.profile && t.status !== "proposed");
  const isStudent = (t: TaskModel) => t.profile === "local";
  const integrated = started.filter((t) => t.status === "integrated");
  const counts = new Map<string, { model: string; student: boolean; count: number }>();
  for (const t of started) {
    const key = `${t.profile}/${t.model}`;
    const c = counts.get(key) ?? { model: t.model, student: isStudent(t), count: 0 };
    c.count += 1;
    counts.set(key, c);
  }
  return {
    total: started.length,
    student: started.filter(isStudent).length,
    escalated: started.filter((t) => !isStudent(t) && t.student_tried).length,
    teacher: started.filter((t) => !isStudent(t) && !t.student_tried).length,
    integrated: integrated.length,
    integratedByStudent: integrated.filter(isStudent).length,
    models: [...counts.values()].sort((a, b) => b.count - a.count || a.model.localeCompare(b.model)),
  };
}

/** Integer percentage (0 if there is no total). */
export const pct = (part: number, total: number) => (total > 0 ? Math.round((part / total) * 100) : 0);
