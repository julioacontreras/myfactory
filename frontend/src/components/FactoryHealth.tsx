// Franja de «salud de la fábrica»: solo aparece si hay alguna alarma (tareas
// paradas por la máquina, esperas largas, disco o memoria justos).
import { useEffect, useState } from "react";

import { api, type FactoryHealth as Health } from "../api/client";
import { formatDate } from "../lib/format";
import { healthAlerts } from "../lib/factoryHealth";

/** Cada cuánto se vuelve a pedir la salud. */
const POLL_MS = 30_000;

export function FactoryHealth({ active }: { active: boolean }) {
  const [health, setHealth] = useState<Health | null>(null);
  useEffect(() => {
    if (!active) return;
    let live = true;
    const load = () =>
      api
        .getFactoryHealth()
        .then((h) => live && setHealth(h))
        // Sin salud no se avisa de nada: no tapa el plan con un error más.
        .catch(() => live && setHealth(null));
    void load();
    const id = setInterval(load, POLL_MS);
    return () => {
      live = false;
      clearInterval(id);
    };
  }, [active]);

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
      <span className="mb-1 block text-xs text-muted">Salud de la fábrica</span>
      <ul className="space-y-1">
        {alerts.map((a) => (
          <li key={a.text} className={a.level === "danger" ? "text-danger" : "text-warn"}>
            {a.text}
          </li>
        ))}
      </ul>
      {health.measured && (
        <p className="mt-1 text-xs text-muted">
          Builds en marcha: {health.builds_running}/{health.builds_total}
          {health.last_cleanup_at && ` · última limpieza ${formatDate(health.last_cleanup_at)}: ${health.last_cleanup}`}
        </p>
      )}
    </div>
  );
}
