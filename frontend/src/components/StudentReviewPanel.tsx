// Modo supervisado del Student: lo que el verificador le aprobó espera aquí a
// una persona, con su diff y el veredicto del revisor. Aprobar lo integra (se
// comprueba otra vez sobre main, sin IA); rechazar lo manda a Claude, que lee
// la nota. Después queda a la vista qué se decidió.
import { useState } from "react";

import { api, type CodeTask } from "../api/client";
import { Button, ErrorText, inputClass } from "./ui";

/** Color de cada línea del diff unificado. */
function lineClass(line: string): string {
  if (line.startsWith("+++") || line.startsWith("---")) return "text-muted";
  if (line.startsWith("@@")) return "text-link";
  if (line.startsWith("+")) return "bg-ok/10 text-ok";
  if (line.startsWith("-")) return "bg-danger/10 text-danger";
  return "text-fg/80";
}

const DECISION: Record<string, string> = {
  approved: "Aprobado: se integra el trabajo del Student",
  rejected: "Rechazado: la programa Claude",
};

export function StudentReviewPanel({ task, onChanged }: { task: CodeTask; onChanged: () => void }) {
  const [note, setNote] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [showDiff, setShowDiff] = useState(task.status === "awaiting_review");
  const sr = task.student_review;
  if (!sr) return null;
  const waiting = task.status === "awaiting_review";

  const decide = async (approve: boolean) => {
    setBusy(true);
    setError(null);
    try {
      await api.reviewStudentTask(task.id, approve, note.trim());
      onChanged();
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setBusy(false);
    }
  };

  return (
    <section
      className={`mt-2 space-y-2 rounded-lg border p-3 text-sm ${waiting ? "border-warn/40 bg-warn/5" : "border-line bg-bg/40"}`}
      aria-label={`Trabajo del Student en la tarea ${task.seq}`}
    >
      <div className="flex flex-wrap items-baseline justify-between gap-2">
        <span className="font-semibold">
          Trabajo del Student <span className="font-mono font-normal text-muted">{sr.version}</span>
        </span>
        <span className="font-mono text-xs text-muted">{sr.path}</span>
      </div>
      <p className="text-xs text-muted">
        Pasó build, tests y test por regla. Revisor: <span className="text-fg/90">{sr.review}</span>
      </p>
      {sr.decision && (
        <p className={`text-xs ${sr.decision === "approved" ? "text-ok" : "text-warn"}`}>
          {DECISION[sr.decision] ?? sr.decision}
          {sr.decided_by && ` · ${sr.decided_by}`}
          {sr.note && ` · «${sr.note}»`}
        </p>
      )}
      <button className="text-xs text-link hover:underline" onClick={() => setShowDiff(!showDiff)}>
        {showDiff ? "Ocultar el diff" : "Ver el diff del Student"}
      </button>
      {showDiff && (
        <pre className="max-h-96 overflow-auto rounded border border-line bg-bg p-2 font-mono text-xs leading-5">
          {sr.diff.split("\n").map((line, i) => (
            <div key={i} className={lineClass(line)}>
              {line || " "}
            </div>
          ))}
        </pre>
      )}
      {waiting && (
        <div className="space-y-2">
          <textarea
            className={`${inputClass} h-16 text-sm`}
            value={note}
            onChange={(e) => setNote(e.target.value)}
            placeholder="Nota (opcional). Si lo rechazas, Claude la lee antes de programarla."
            aria-label={`Nota sobre el trabajo del Student en la tarea ${task.seq}`}
          />
          <div className="flex flex-wrap gap-2">
            <Button disabled={busy} onClick={() => decide(true)}>
              Aprobar e integrar
            </Button>
            <Button variant="secondary" disabled={busy} onClick={() => decide(false)}>
              Rechazar: que la haga Claude
            </Button>
          </div>
        </div>
      )}
      <ErrorText error={error} />
    </section>
  );
}
