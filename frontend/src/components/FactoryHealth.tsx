// Franja de «salud de la fábrica»: solo aparece si hay alguna alarma (tareas
// paradas por la máquina, esperas largas, disco o memoria justos). Con un
// aviso de memoria ofrece liberarla.
import { useCallback, useEffect, useState } from "react";

import { api, type FactoryHealth as Health } from "../api/client";
import { formatDate } from "../lib/format";
import { buildMemoryLine, healthAlerts, offersFreeMemory } from "../lib/factoryHealth";
import { Button } from "./ui";

/** Cada cuánto se vuelve a pedir la salud. */
const POLL_MS = 30_000;

export function FactoryHealth({ active }: { active: boolean }) {
  const [health, setHealth] = useState<Health | null>(null);
  const [freeing, setFreeing] = useState(false);
  const [freed, setFreed] = useState<{ ok: boolean; text: string } | null>(null);
  const load = useCallback(
    (live: () => boolean = () => true) =>
      api
        .getFactoryHealth()
        .then((h) => live() && setHealth(h))
        // Sin salud no se avisa de nada: no tapa el plan con un error más.
        .catch(() => live() && setHealth(null)),
    [],
  );
  useEffect(() => {
    if (!active) return;
    let live = true;
    void load(() => live);
    const id = setInterval(() => load(() => live), POLL_MS);
    return () => {
      live = false;
      clearInterval(id);
    };
  }, [active, load]);

  const freeMemory = async () => {
    setFreeing(true);
    try {
      const r = await api.freeMemory();
      setFreed({ ok: true, text: r.summary });
    } catch (e) {
      setFreed({ ok: false, text: e instanceof Error ? e.message : String(e) });
    } finally {
      setFreeing(false);
      void load();
    }
  };

  if (!active || !health) return null;
  const alerts = healthAlerts(health);
  if (alerts.length === 0) return null;
  const danger = alerts.some((a) => a.level === "danger");
  return (
    <div
      className={`mb-3 rounded-lg border px-3 py-2 text-sm ${
        danger ? "border-danger/40 bg-danger/10" : "border-warn/40 bg-warn/10"
      }`}
    >
      <div className="mb-1 flex items-center justify-between gap-2">
        <span className="text-xs text-muted">Salud de la fábrica</span>
        {offersFreeMemory(alerts) && (
          <Button
            variant="secondary"
            onClick={() => void freeMemory()}
            disabled={freeing}
            title="Para los contenedores de build que siguen vivos sin una tarea en marcha. Los builds en marcha no se tocan."
          >
            {freeing ? "Liberando…" : "Liberar memoria"}
          </Button>
        )}
      </div>
      <ul className="space-y-1">
        {alerts.map((a) => (
          <li key={a.text} className={a.level === "danger" ? "text-danger" : "text-warn"}>
            {a.text}
          </li>
        ))}
      </ul>
      {freed && <p className={`mt-1 text-xs ${freed.ok ? "text-muted" : "text-danger"}`}>{freed.text}</p>}
      {health.measured && (
        <p className="mt-1 text-xs text-muted">
          Builds en marcha: {health.builds_running}/{health.builds_total}
          {health.last_cleanup_at && ` · última limpieza ${formatDate(health.last_cleanup_at)}: ${health.last_cleanup}`}
        </p>
      )}
      {health.measured && buildMemoryLine(health) && (
        <p className="text-xs text-muted">{buildMemoryLine(health)}</p>
      )}
    </div>
  );
}
