// Jira: valores del proyecto que lo configuran, comprobación de la conexión
// y estado de las acciones pendientes.
import { useCallback, useEffect, useState } from "react";

import { api, type JiraCheck, type TicketList, type Value } from "../api/client";
import { Button, Card, ErrorText } from "./ui";

/** Valores de Jira: nombre, si es obligatorio, si debe ser secreto y qué es. */
export const JIRA_VALUES: { name: string; required: boolean; secret: boolean; help: string }[] = [
  { name: "JIRA_URL", required: true, secret: false, help: "https://<empresa>.atlassian.net" },
  { name: "JIRA_EMAIL", required: true, secret: false, help: "correo de la cuenta de Atlassian" },
  { name: "JIRA_API_TOKEN", required: true, secret: true, help: "API token de esa cuenta (secreto)" },
  { name: "JIRA_PROJECT_KEY", required: true, secret: false, help: "clave del proyecto de Jira, como TIENDA" },
  { name: "JIRA_ISSUE_TYPE", required: false, secret: false, help: "tipo de incidencia (por defecto Task)" },
];

export function JiraCard({ projectId, values }: { projectId: string; values: Value[] }) {
  const [status, setStatus] = useState<TicketList | null>(null);
  const [check, setCheck] = useState<JiraCheck | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const load = useCallback(() => {
    api
      .listTickets(projectId)
      .then(setStatus)
      .catch((e: Error) => setError(e.message));
  }, [projectId]);
  useEffect(load, [load, values]);

  const byName = new Map(values.map((v) => [v.name, v]));
  const used = JIRA_VALUES.some((d) => byName.has(d.name));

  const test = async () => {
    setBusy(true);
    setError(null);
    setCheck(null);
    try {
      setCheck(await api.checkJira(projectId));
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setBusy(false);
    }
  };

  return (
    <Card
      title="Jira"
      actions={
        <Button variant="secondary" onClick={test} disabled={busy || !used}>
          {busy ? "Comprobando…" : "Probar conexión"}
        </Button>
      }
    >
      <p className="text-sm text-muted">
        Al aprobar un plan se crea un ticket por tarea, con su módulo como etiqueta. Cuando la tarea empieza, la tarjeta
        pasa a «en curso»; cuando se integra, se comenta el commit y pasa a «hecho»; si se bloquea o falla, se comenta el
        motivo. También al revés: si alguien mueve a «por hacer» una tarea bloqueada o fallida, se reintenta; si la mueve
        a «hecho» o borra el ticket antes de que termine, se cancela (se revisa cada minuto). Sin estos valores, el
        proyecto no usa Jira.
      </p>
      <ul className="mt-3 space-y-1 text-sm">
        {JIRA_VALUES.map((d) => {
          const v = byName.get(d.name);
          const problem = !v ? (d.required && used ? "falta" : "") : d.secret && !v.is_secret ? "debe ser secreto" : "";
          return (
            <li key={d.name} className="flex flex-wrap items-baseline gap-2">
              <span
                className={`inline-block h-2 w-2 rounded-full ${problem ? "bg-danger" : v ? "bg-ok" : "bg-muted/40"}`}
              />
              <span className="font-mono">{d.name}</span>
              <span className="text-xs text-muted">{d.help}</span>
              {problem && <span className="text-xs text-danger">{problem}</span>}
            </li>
          );
        })}
      </ul>
      {check && (
        <p
          className={`mt-3 rounded-lg border px-3 py-2 text-sm ${check.ok ? "border-ok/40 bg-ok/10 text-ok" : "border-danger/40 bg-danger/10 text-danger"}`}
        >
          {check.message}
        </p>
      )}
      {status?.configured && (
        <p className="mt-3 text-xs text-muted">
          {status.tickets.filter((t) => t.state === "created").length} tickets creados
          {status.pending_actions > 0 && ` · ${status.pending_actions} acciones pendientes con Jira`}
        </p>
      )}
      {status?.last_error && (
        <p className="mt-2 rounded border border-warn/30 bg-warn/10 px-2 py-1 text-xs text-warn">
          Último error: {status.last_error}
        </p>
      )}
      <ErrorText error={error} />
    </Card>
  );
}
