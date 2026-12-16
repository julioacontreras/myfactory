// Estado de los modelos de un plan: qué parte de sus tareas programa el
// Student (modelo local) y qué parte Claude (el Teacher), y con qué modelo.
// Sirve para ver si el Student va progresando.
import { Link } from "react-router";

import type { CodeTask } from "../api/client";
import { modelShare, pct } from "../lib/distill";

function Segment({ part, total, className, title }: { part: number; total: number; className: string; title: string }) {
  if (part === 0) return null;
  return <div className={`h-2 ${className}`} style={{ width: `${(part / total) * 100}%` }} title={title} />;
}

export function ModelSharePanel({ tasks, projectId }: { tasks: CodeTask[]; projectId: string }) {
  const s = modelShare(tasks);
  if (s.total === 0) return null;
  const teacherAll = s.teacher + s.escalated;
  return (
    <section className="mt-4 rounded-lg border border-line bg-bg/40 p-4" aria-label="Modelos del plan">
      <div className="flex flex-wrap items-baseline justify-between gap-2 text-sm">
        <span className="font-semibold">Teacher y Student</span>
        <span className="tabular-nums text-muted">
          {s.total} {s.total === 1 ? "tarea" : "tareas"} con modelo
        </span>
      </div>
      <div className="mt-2 flex overflow-hidden rounded bg-elevated">
        <Segment part={s.student} total={s.total} className="bg-ok" title={`Student: ${s.student}`} />
        <Segment
          part={s.escalated}
          total={s.total}
          className="bg-warn"
          title={`Claude tras fallar el Student: ${s.escalated}`}
        />
        <Segment part={s.teacher} total={s.total} className="bg-violet" title={`Claude: ${s.teacher}`} />
      </div>
      <div className="mt-2 flex flex-wrap gap-x-5 gap-y-1 text-sm">
        <span>
          <span className="mr-1.5 inline-block h-2 w-2 rounded-full bg-ok" />
          Student <strong className="tabular-nums">{pct(s.student, s.total)} %</strong>
        </span>
        {s.escalated > 0 && (
          <span title="Las empezó el Student, no pasó el verificador y las terminó Claude">
            <span className="mr-1.5 inline-block h-2 w-2 rounded-full bg-warn" />
            Claude tras fallar el Student <strong className="tabular-nums">{pct(s.escalated, s.total)} %</strong>
            <span className="text-muted"> ({s.escalated})</span>
          </span>
        )}
        <span>
          <span className="mr-1.5 inline-block h-2 w-2 rounded-full bg-violet" />
          Teacher (Claude) <strong className="tabular-nums">{pct(s.teacher, s.total)} %</strong>
          {s.escalated > 0 && <span className="text-muted"> · {pct(teacherAll, s.total)} % con las anteriores</span>}
        </span>
        {s.integrated > 0 && (
          <span className="text-muted">
            Integradas por el Student: {s.integratedByStudent} de {s.integrated} (
            {pct(s.integratedByStudent, s.integrated)} %)
          </span>
        )}
      </div>
      <ul className="mt-2 flex flex-wrap gap-2 text-xs">
        {s.models.map((m) => (
          <li
            key={`${m.student}/${m.model}`}
            className={`rounded px-1.5 py-0.5 font-mono ${m.student ? "bg-ok/15 text-ok" : "bg-violet/20 text-[#c4a1ff]"}`}
          >
            {m.model} · {m.count}
          </li>
        ))}
      </ul>
      {s.student === 0 && s.escalated === 0 && (
        <p className="mt-2 text-xs text-muted">
          El Student aún no programa en este plan: solo toma tareas bajas de un fichero de <code>src/ops/</code>, con
          el permiso del proyecto y una versión activa (<Link to={`/p/${projectId}/models`} className="text-link hover:underline">Models</Link>).
        </p>
      )}
    </section>
  );
}
