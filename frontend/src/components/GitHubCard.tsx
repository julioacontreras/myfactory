// GitHub: the token myfactory-runner uses to push the changes of external
// tasks and trigger the deployment actions, and a button to check it.
import { useState, type FormEvent } from "react";

import { api, type JiraCheck, type Value } from "../api/client";
import { Button, Card, ErrorText, inputClass } from "./ui";

const TOKEN = "GITHUB_TOKEN";

export function GitHubCard({
  projectId,
  values,
  onSaved,
}: {
  projectId: string;
  values: Value[];
  onSaved: () => Promise<void>;
}) {
  const cur = values.find((v) => v.name === TOKEN);
  const [token, setToken] = useState("");
  const [busy, setBusy] = useState(false);
  const [testing, setTesting] = useState(false);
  const [saved, setSaved] = useState(false);
  const [check, setCheck] = useState<JiraCheck | null>(null);
  const [error, setError] = useState<string | null>(null);

  const save = async (e: FormEvent) => {
    e.preventDefault();
    const value = token.trim();
    if (!value) return;
    setBusy(true);
    setError(null);
    setSaved(false);
    setCheck(null);
    try {
      await api.setValue(projectId, TOKEN, {
        value,
        is_secret: true,
        destination: "github",
        environment: "",
      });
      await onSaved();
      setToken("");
      setSaved(true);
    } catch (err) {
      setError((err as Error).message);
    } finally {
      setBusy(false);
    }
  };

  const test = async () => {
    setTesting(true);
    setError(null);
    setCheck(null);
    try {
      setCheck(await api.testGithub(projectId));
    } catch (err) {
      setError((err as Error).message);
    } finally {
      setTesting(false);
    }
  };

  return (
    <Card
      title="GitHub"
      actions={
        <Button variant="secondary" onClick={test} disabled={testing || !cur}>
          {testing ? "Checking…" : "Test connection"}
        </Button>
      }
    >
      <p className="text-sm text-muted">
        With this token, <code>myfactory-runner</code> pushes the changes of
        external tasks to <code>develop</code> and triggers the deployment
        actions. Without it, it uses whatever is configured on the machine
        where it runs (<code>git</code> and <code>gh</code>).
      </p>
      <ol className="mt-2 list-decimal space-y-0.5 pl-5 text-xs text-muted">
        <li>
          On GitHub: Settings → Developer settings → Personal access tokens.
        </li>
        <li>
          Fine-grained: choose the project's repositories and grant{" "}
          <span className="font-mono">Contents</span> and{" "}
          <span className="font-mono">Actions</span> as "Read and write" (and{" "}
          <span className="font-mono">Workflows</span> if tasks may
          change files in <span className="font-mono">.github/workflows</span>).
        </li>
        <li>
          Classic: <span className="font-mono">repo</span> and{" "}
          <span className="font-mono">workflow</span> scopes. If the organization uses
          SSO, authorize the token for it.
        </li>
      </ol>
      <form onSubmit={save} className="mt-4 space-y-3">
        <label className="block text-sm">
          <span className="mb-1 flex flex-wrap items-baseline gap-2">
            <span className="font-mono">{TOKEN}</span>
            <span className="text-xs text-muted">
              personal access token (secret)
            </span>
            {cur && !cur.is_secret && (
              <span className="text-xs text-danger">must be secret</span>
            )}
          </span>
          <input
            className={inputClass}
            type="password"
            autoComplete="off"
            value={token}
            onChange={(e) => setToken(e.target.value)}
            placeholder={cur ? "saved (type to change it)" : ""}
          />
        </label>
        <div className="flex items-center gap-3">
          <Button type="submit" disabled={busy || !token.trim()}>
            {busy ? "Saving…" : "Save"}
          </Button>
          {saved && (
            <span className="text-xs text-ok">
              Saved. Click "Test connection" to check it.
            </span>
          )}
        </div>
      </form>
      {check && (
        <p
          className={`mt-3 rounded-lg border px-3 py-2 text-sm ${check.ok ? "border-ok/40 bg-ok/10 text-ok" : "border-danger/40 bg-danger/10 text-danger"}`}
        >
          {check.message}
        </p>
      )}
      <ErrorText error={error} />
    </Card>
  );
}
