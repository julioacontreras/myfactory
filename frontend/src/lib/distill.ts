// Modelos propios: lo que la página Models calcula de las métricas de
// myfactory-distill, sin depender de React.

/** Resumen del benchmark de una versión (lo que guarda `metrics.benchmark`). */
export type Benchmark = {
  cases: number;
  /** Casos que no dejan el `NotImplemented`. `null` en evaluaciones anteriores. */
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

/** «12 de 20 pasan (60 %) · 14 implementan · 18 compilan · 1,2 s por caso». */
export function benchmarkText(metrics: unknown): string {
  const b = benchmarkOf(metrics);
  if (!b) return "";
  if (b.cases === 0) return "sin casos de benchmark";
  const pct = Math.round((b.passed / b.cases) * 100);
  const secs = (b.latency_ms_avg / 1000).toFixed(1).replace(".", ",");
  const impl = b.implemented === null ? "" : ` · ${b.implemented} implementan`;
  return `${b.passed} de ${b.cases} pasan (${pct} %)${impl} · ${b.compiled} compilan · ${secs} s por caso`;
}

/** Un punto del gráfico de evolución: una versión con benchmark. */
export type EvolutionPoint = {
  version: string;
  trained: boolean;
  active: boolean;
  cases: number;
  passed: number;
  compiled: number;
  /** Porcentajes sobre los casos del benchmark (0–100). */
  passedPct: number;
  compiledPct: number;
};

/** Las versiones con benchmark, de la más antigua a la más nueva. Las que
 * no llegaron a evaluarse (fallidas, en curso) no tienen punto. */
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

/** Pérdida de entrenamiento y validación, si las hay. */
export function lossText(metrics: unknown): string {
  const t = (metrics as { train?: { train_loss?: number; valid_loss?: number } } | null)?.train;
  if (!t) return "";
  const parts = [];
  if (typeof t.train_loss === "number") parts.push(`train ${t.train_loss.toFixed(3)}`);
  if (typeof t.valid_loss === "number") parts.push(`valid ${t.valid_loss.toFixed(3)}`);
  return parts.join(" · ");
}

/** Recuento de una clave en una lista de recuentos. */
export function countOf(counts: { key: string; count: number }[], key: string): number {
  return counts.find((c) => c.key === key)?.count ?? 0;
}

/** Se puede activar: evaluada o retirada (volver atrás). */
export const canActivate = (status: string) => status === "evaluated" || status === "retired";

export const VERSION_STATUS_LABEL: Record<string, string> = {
  training: "Entrenando",
  evaluating: "Evaluando",
  evaluated: "Evaluada",
  active: "Activa",
  retired: "Retirada",
  failed: "Fallida",
};

export const ORIGIN_LABEL: Record<string, string> = {
  teacher: "Claude",
  student: "Student",
  teacher_correction: "Claude corrige al Student",
};

export const EXAMPLE_STATUS_LABEL: Record<string, string> = {
  candidate: "Candidato",
  approved: "Aprobado",
  quarantined: "Cuarentena",
  rejected: "Rechazado",
};

/** Ajustes de distill del proyecto (apagados si no están). */
export function distillSettings(effective: unknown): { collect: boolean; use_student: boolean; supervise: boolean } {
  const d = (effective as { distill?: { collect?: boolean; use_student?: boolean; supervise?: boolean } } | null)
    ?.distill;
  // Supervisado salvo que se apague.
  return { collect: d?.collect === true, use_student: d?.use_student === true, supervise: d?.supervise !== false };
}

/** Lo mínimo de una tarea para repartirla entre el Teacher y el Student. */
type TaskModel = { status: string; profile: string; model: string; student_tried?: boolean };

export type ModelShare = {
  /** Tareas que ya tienen modelo (en marcha o terminadas). */
  total: number;
  student: number;
  /** El Student lo intentó y la terminó Claude tras subir de perfil. */
  escalated: number;
  teacher: number;
  /** Lo mismo, solo de las integradas. */
  integrated: number;
  integratedByStudent: number;
  /** Modelos y cuántas tareas lleva cada uno, de más a menos. */
  models: { model: string; student: boolean; count: number }[];
};

/** Reparto de las tareas de un plan entre el Student (perfil local) y Claude. */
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

/** Porcentaje entero (0 si no hay total). */
export const pct = (part: number, total: number) => (total > 0 ? Math.round((part / total) * 100) : 0);
