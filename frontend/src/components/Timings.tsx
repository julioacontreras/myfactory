// Where the time goes: one row per step, with a bar for its share of the
// total. The slowest step is highlighted.
import { formatSpan, type Timings } from "../lib/timings";

export function TimingsTable({ timings }: { timings: Timings }) {
  const model = timings.rows.some((r) => r.calls !== undefined);
  return (
    <div className="overflow-x-auto">
      <table className="w-full text-sm">
        <thead>
          <tr className="text-left text-xs text-muted">
            <th className="py-1 pr-3 font-normal">Step</th>
            <th className="py-1 pr-3 text-right font-normal">Time</th>
            <th className="w-1/3 py-1 pr-3 font-normal">Share of total</th>
            {model && (
              <>
                <th className="py-1 pr-3 text-right font-normal" title="Adding up concurrent calls">
                  Model
                </th>
                <th className="py-1 pr-3 text-right font-normal">Calls</th>
                <th className="py-1 pr-3 text-right font-normal">Output tokens</th>
                <th className="py-1 pr-3 text-right font-normal" title="Output tokens per model second">
                  Tokens/s
                </th>
                <th className="py-1 text-right font-normal" title="Retries and time lost to failures and waits">
                  Lost
                </th>
              </>
            )}
          </tr>
        </thead>
        <tbody>
          {timings.rows.map((r) => {
            const slowest = r.name === timings.slowest;
            return (
              <tr key={r.name} className="border-t border-line">
                <td className={`py-1.5 pr-3 ${slowest ? "font-semibold" : ""}`}>
                  {r.name}
                  {slowest && <span className="ml-2 rounded bg-warn/15 px-1.5 py-0.5 text-xs text-warn">slowest</span>}
                </td>
                <td className="py-1.5 pr-3 text-right tabular-nums">{formatSpan(r.seconds)}</td>
                <td className="py-1.5 pr-3">
                  <div className="flex items-center gap-2">
                    <div className="h-1.5 flex-1 rounded bg-elevated">
                      <div
                        className={`h-1.5 rounded ${slowest ? "bg-warn" : "bg-primary"}`}
                        style={{ width: `${Math.max(r.share * 100, 0.5)}%` }}
                      />
                    </div>
                    <span className="w-10 text-right text-xs tabular-nums text-muted">{Math.round(r.share * 100)} %</span>
                  </div>
                </td>
                {model && (
                  <>
                    <td className="py-1.5 pr-3 text-right tabular-nums text-muted">
                      {r.modelSeconds ? formatSpan(r.modelSeconds) : "—"}
                    </td>
                    <td className="py-1.5 pr-3 text-right tabular-nums text-muted">{r.calls || "—"}</td>
                    <td className="py-1.5 pr-3 text-right tabular-nums text-muted">
                      {r.outputTokens ? r.outputTokens.toLocaleString("en") : "—"}
                    </td>
                    <td className="py-1.5 pr-3 text-right tabular-nums text-muted">{r.tokensPerSecond ?? "—"}</td>
                    <td className={`py-1.5 text-right tabular-nums ${r.lostSeconds ? "text-danger" : "text-muted"}`}>
                      {r.retries || r.lostSeconds
                        ? `${formatSpan(r.lostSeconds ?? 0)} (${r.retries} ${r.retries === 1 ? "retry" : "retries"})`
                        : "—"}
                    </td>
                  </>
                )}
              </tr>
            );
          })}
          <tr className="border-t border-line font-semibold">
            <td className="py-1.5 pr-3">Total</td>
            <td className="py-1.5 pr-3 text-right tabular-nums">{formatSpan(timings.total)}</td>
            <td colSpan={model ? 7 : 1} />
          </tr>
        </tbody>
      </table>
      {model && (
        <p className="mt-2 text-xs text-muted">
          "Model" adds up concurrent calls: if it is larger than the time, that step ran in parallel. The model
          spends most of its time on what it writes (output tokens).
        </p>
      )}
    </div>
  );
}
