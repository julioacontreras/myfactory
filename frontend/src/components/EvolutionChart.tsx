// Student evolution: the benchmark of each version, from oldest to
// newest. Two lines on the same scale (% of cases): how many compile
// and how many pass everything (build, tests and per-rule test). The versions table
// below has the same numbers.
import { useCallback, useRef, useState } from "react";

import type { EvolutionPoint } from "../lib/distill";

// Categorical palette (dark steps), validated on the #151d30 surface.
// Drawn in this order: "Pass" on top and with the smaller dot, so
// both are visible when they overlap (everything that compiles passes).
const SERIES = [
  { key: "compiledPct", label: "Compile", color: "#e76624", r: 7, count: (p: EvolutionPoint) => p.compiled },
  { key: "passedPct", label: "Pass", color: "#338ced", r: 4, count: (p: EvolutionPoint) => p.passed },
] as const;

const H = 220;
const PAD = { top: 12, right: 32, bottom: 36, left: 44 };
const TICKS = [0, 25, 50, 75, 100];

export function EvolutionChart({ points }: { points: EvolutionPoint[] }) {
  const [hover, setHover] = useState<number | null>(null);
  // The real width of the card: the SVG is not scaled and the text has the same size
  // as the rest of the page.
  const [W, setW] = useState(640);
  const box = useRef<ResizeObserver | null>(null);
  const measure = useCallback((el: HTMLDivElement | null) => {
    box.current?.disconnect();
    if (!el) return;
    box.current = new ResizeObserver(([e]) => e && setW(Math.max(320, Math.round(e.contentRect.width))));
    box.current.observe(el);
  }, []);
  if (points.length === 0) {
    return <p className="text-sm text-muted">No versions with a benchmark yet.</p>;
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
        <span>% of benchmark cases</span>
      </div>
      <div className="relative" ref={measure}>
        <svg
          width={W}
          height={H}
          className="block"
          role="img"
          aria-label={`Benchmark evolution: ${points
            .map((q) => `${q.version} passes ${q.passed} of ${q.cases}`)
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
                {q.active ? "active" : q.trained ? "" : "base"}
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
                {p.active ? "active · " : ""}
                {p.trained ? "trained" : "base model"}
              </span>
            </div>
            {[...SERIES].reverse().map((s) => (
              <div key={s.key} className="flex items-center gap-1.5">
                <span className="inline-block h-2 w-2 rounded-full" style={{ background: s.color }} />
                <span className="text-muted">{s.label}</span>
                <span className="ml-auto tabular-nums">
                  {s.count(p)} of {p.cases} ({Math.round(p[s.key])} %)
                </span>
              </div>
            ))}
          </div>
        )}
      </div>
    </div>
  );
}
