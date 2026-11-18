// Dónde se va el tiempo: una fila por paso, con una barra de su parte del
// total. El paso que más tarda se marca.
import { formatSpan, type Timings } from "../lib/timings";

export function TimingsTable({ timings }: { timings: Timings }) {
  const model = timings.rows.some((r) => r.calls !== undefined);
  return (
    <div className="overflow-x-auto">
      <table className="w-full text-sm">
        <thead>
          <tr className="text-left text-xs text-muted">
            <th className="py-1 pr-3 font-normal">Paso</th>
            <th className="py-1 pr-3 text-right font-normal">Tiempo</th>
            <th className="w-1/3 py-1 pr-3 font-normal">Parte del total</th>
            {model && (
              <>
                <th className="py-1 pr-3 text-right font-normal" title="Sumando las llamadas que van a la vez">
                  Modelo
                </th>
                <th className="py-1 pr-3 text-right font-normal">Llamadas</th>
                <th className="py-1 pr-3 text-right font-normal">Tokens escritos</th>
                <th className="py-1 pr-3 text-right font-normal" title="Tokens escritos por segundo de modelo">
                  Tokens/s
                </th>
                <th className="py-1 text-right font-normal" title="Reintentos y tiempo perdido en fallos y esperas">
                  Perdido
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
                  {slowest && <span className="ml-2 rounded bg-warn/15 px-1.5 py-0.5 text-xs text-warn">el más lento</span>}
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
                      {r.outputTokens ? r.outputTokens.toLocaleString("es") : "—"}
                    </td>
                    <td className="py-1.5 pr-3 text-right tabular-nums text-muted">{r.tokensPerSecond ?? "—"}</td>
                    <td className={`py-1.5 text-right tabular-nums ${r.lostSeconds ? "text-danger" : "text-muted"}`}>
                      {r.retries || r.lostSeconds
                        ? `${formatSpan(r.lostSeconds ?? 0)} (${r.retries} reintento${r.retries === 1 ? "" : "s"})`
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
          «Modelo» suma las llamadas que van a la vez: si es mayor que el tiempo, ese paso se hizo en paralelo. El
          modelo tarda sobre todo por lo que escribe (tokens escritos).
        </p>
      )}
    </div>
  );
}
