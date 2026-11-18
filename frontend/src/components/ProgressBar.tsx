// Barra de progreso de un trabajo largo, con lo que lleva y lo que queda.
// Se refresca cada segundo para que el tiempo avance entre pasos.
import { useEffect, useState } from "react";

import { formatDuration, remainingText, type Progress } from "../lib/progress";

/** La hora actual, cada segundo mientras `active`. */
export function useNow(active: boolean): number {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    if (!active) return;
    const t = setInterval(() => setNow(Date.now()), 1000);
    return () => clearInterval(t);
  }, [active]);
  return now;
}

export function ProgressBar({ progress }: { progress: Progress }) {
  const pct = Math.round(progress.fraction * 100);
  const left = remainingText(progress);
  return (
    <div className="mt-3">
      <div className="mb-1 flex flex-wrap items-baseline justify-between gap-2 text-sm">
        <span>{progress.label}</span>
        <span className="text-muted">
          {formatDuration(progress.elapsedSeconds)}
          {left && ` · ${left}`}
        </span>
      </div>
      <div
        className="h-2 overflow-hidden rounded-full bg-elevated"
        role="progressbar"
        aria-valuemin={0}
        aria-valuemax={100}
        aria-valuenow={pct}
        aria-label={progress.label}
      >
        <div className="h-full rounded-full bg-violet transition-[width] duration-1000" style={{ width: `${pct}%` }} />
      </div>
    </div>
  );
}
