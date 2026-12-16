// Evolución del Student: el benchmark de cada versión, de la más antigua a la
// más nueva. Dos líneas en la misma escala (% de los casos): cuántos compilan
// y cuántos pasan todo (build, tests y test por regla). La tabla de versiones
// de debajo tiene los mismos números.
import { useCallback, useRef, useState } from "react";

import type { EvolutionPoint } from "../lib/distill";

// Paleta categórica (pasos oscuros), validada sobre la superficie #151d30.
// Se dibujan en este orden: «Pasan» encima y con el punto más pequeño, para
// que se vean las dos cuando coinciden (todo lo que compila pasa).
const SERIES = [
  { key: "compiledPct", label: "Compilan", color: "#e76624", r: 7, count: (p: EvolutionPoint) => p.compiled },
  { key: "passedPct", label: "Pasan", color: "#338ced", r: 4, count: (p: EvolutionPoint) => p.passed },
] as const;

const H = 220;
const PAD = { top: 12, right: 32, bottom: 36, left: 44 };
const TICKS = [0, 25, 50, 75, 100];

export function EvolutionChart({ points }: { points: EvolutionPoint[] }) {
  const [hover, setHover] = useState<number | null>(null);
  // El ancho real de la tarjeta: el SVG no se escala y el texto mide lo mismo
  // que el resto de la página.
  const [W, setW] = useState(640);
  const box = useRef<ResizeObserver | null>(null);
  const measure = useCallback((el: HTMLDivElement | null) => {
    box.current?.disconnect();
    if (!el) return;
    box.current = new ResizeObserver(([e]) => e && setW(Math.max(320, Math.round(e.contentRect.width))));
    box.current.observe(el);
  }, []);
  if (points.length === 0) {
    return <p className="text-sm text-muted">Aún no hay versiones con benchmark.</p>;
  }
  const plotW = W - PAD.left - PAD.right;
  const plotH = H - PAD.top - PAD.bottom;
  const step = points.length > 1 ? plotW / (points.length - 1) : 0;
  const x = (i: number) => PAD.left + (points.length > 1 ? i * step : plotW / 2);
  const y = (pct: number) => PAD.top + plotH * (1 - pct / 100);
  const band = points.length > 1 ? step : plotW;
  const p = hover === null ? null : points[hover];

  return (
    <div>
      <div className="mb-2 flex flex-wrap gap-4 text-xs text-muted" aria-hidden="true">
        {[...SERIES].reverse().map((s) => (
          <span key={s.key} className="flex items-center gap-1.5">
            <span className="inline-block h-0.5 w-4 rounded" style={{ background: s.color }} />
            {s.label}
          </span>
        ))}
        <span>% de los casos del benchmark</span>
      </div>
      <div className="relative" ref={measure}>
        <svg
          width={W}
          height={H}
          className="block"
          role="img"
          aria-label={`Evolución del benchmark: ${points
            .map((q) => `${q.version} pasan ${q.passed} de ${q.cases}`)
            .join(", ")}`}
          onMouseLeave={() => setHover(null)}
        >
          {TICKS.map((t) => (
            <g key={t}>
              <line x1={PAD.left} x2={W - PAD.right} y1={y(t)} y2={y(t)} stroke="#29364d" strokeWidth={1} />
              <text x={PAD.left - 8} y={y(t)} dy="0.32em" textAnchor="end" fontSize={12} fill="#94a3b8">
                {t} %
              </text>
            </g>
          ))}
          {points.map((q, i) => (
            <g key={q.version}>
              <text x={x(i)} y={H - PAD.bottom + 16} textAnchor="middle" fontSize={12} fill="#94a3b8">
                {q.version}
              </text>
              <text x={x(i)} y={H - PAD.bottom + 29} textAnchor="middle" fontSize={11} fill="#94a3b8">
                {q.active ? "activa" : q.trained ? "" : "base"}
              </text>
            </g>
          ))}
          {p && hover !== null && (
            <line
              x1={x(hover)}
              x2={x(hover)}
              y1={PAD.top}
              y2={H - PAD.bottom}
              stroke="#94a3b8"
              strokeWidth={1}
            />
          )}
          {SERIES.map((s) => (
            <g key={s.key}>
              {points.length > 1 && (
                <polyline
                  points={points.map((q, i) => `${x(i)},${y(q[s.key])}`).join(" ")}
                  fill="none"
                  stroke={s.color}
                  strokeWidth={2}
                  strokeLinejoin="round"
                  strokeLinecap="round"
                />
              )}
              {points.map((q, i) => (
                <circle
                  key={q.version}
                  cx={x(i)}
                  cy={y(q[s.key])}
                  r={hover === i ? s.r + 1 : s.r}
                  fill={s.color}
                  stroke="#151d30"
                  strokeWidth={2}
                />
              ))}
            </g>
          ))}
          {points.map((q, i) => (
            <rect
              key={q.version}
              x={x(i) - band / 2}
              y={PAD.top}
              width={band}
              height={plotH}
              fill="transparent"
              onMouseEnter={() => setHover(i)}
            />
          ))}
        </svg>
        {p && hover !== null && (
          <div
            className="pointer-events-none absolute top-0 z-10 w-48 rounded-lg border border-line bg-elevated p-2 text-xs shadow-lg"
            style={{
              left: `${(x(hover) / W) * 100}%`,
              transform: hover > points.length / 2 ? "translateX(calc(-100% - 12px))" : "translateX(12px)",
            }}
          >
            <div className="mb-1 font-mono font-semibold">
              {p.version}
              <span className="ml-2 font-sans font-normal text-muted">
                {p.active ? "activa · " : ""}
                {p.trained ? "entrenada" : "modelo base"}
              </span>
            </div>
            {[...SERIES].reverse().map((s) => (
              <div key={s.key} className="flex items-center gap-1.5">
                <span className="inline-block h-2 w-2 rounded-full" style={{ background: s.color }} />
                <span className="text-muted">{s.label}</span>
                <span className="ml-auto tabular-nums">
                  {s.count(p)} de {p.cases} ({Math.round(p[s.key])} %)
                </span>
              </div>
            ))}
          </div>
        )}
      </div>
    </div>
  );
}
