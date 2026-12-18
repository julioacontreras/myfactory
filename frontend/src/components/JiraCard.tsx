// Jira: the project values that configure it, connection check
// and status of pending actions.
import { useCallback, useEffect, useState } from "react";

import { api, type JiraCheck, type TicketList, type Value } from "../api/client";
import { Button, Card, ErrorText } from "./ui";

/** Jira values: name, whether it is required, whether it must be secret and what it is. */
export const JIRA_VALUES: { name: string; required: boolean; secret: boolean; help: string }[] = [
  { name: "JIRA_URL", required: true, secret: false, help: "https://<company>.atlassian.net" },
  { name: "JIRA_EMAIL", required: true, secret: false, help: "Atlassian account email" },
  { name: "JIRA_API_TOKEN", required: true, secret: true, help: "API token of that account (secret)" },
  { name: "JIRA_PROJECT_KEY", required: true, secret: false, help: "Jira project key, such as SHOP" },
  { name: "JIRA_ISSUE_TYPE", required: false, secret: false, help: "issue type (default Task)" },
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
          {busy ? "Checking…" : "Test connection"}
        </Button>
      }
    >
      <p className="text-sm text-muted">
        When a plan is approved, one ticket is created per task, with its module as a label. When the task starts, the card
        moves to "in progress"; when it is integrated, the commit is commented and it moves to "done"; if it gets blocked or fails, the
        reason is commented. It also works the other way: if someone moves a blocked or failed task to "to do", it is retried; if they move it
        to "done" or delete the ticket before it finishes, it is cancelled (checked every minute). Without these values, the
        project does not use Jira.
      </p>
      <ul className="mt-3 space-y-1 text-sm">
        {JIRA_VALUES.map((d) => {
          const v = byName.get(d.name);
          const problem = !v ? (d.required && used ? "missing" : "") : d.secret && !v.is_secret ? "must be secret" : "";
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
          {status.tickets.filter((t) => t.state === "created").length} tickets created
          {status.pending_actions > 0 && ` · ${status.pending_actions} pending Jira actions`}
        </p>
      )}
      {status?.last_error && (
        <p className="mt-2 rounded border border-warn/30 bg-warn/10 px-2 py-1 text-xs text-warn">
          Last error: {status.last_error}
        </p>
      )}
      <ErrorText error={error} />
    </Card>
  );
}
