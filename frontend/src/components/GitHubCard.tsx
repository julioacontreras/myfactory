// GitHub: el token con el que myfactory-runner sube los cambios de las tasks
// external y lanza las actions de despliegue, y un botón para comprobarlo.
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
          {testing ? "Comprobando…" : "Probar conexión"}
        </Button>
      }
    >
      <p className="text-sm text-muted">
        Con este token, <code>myfactory-runner</code> sube a{" "}
        <code>develop</code> los cambios de las tasks external y lanza las
        actions de despliegue. Sin él, usa lo que tenga configurado el equipo
        donde corre (<code>git</code> y <code>gh</code>).
      </p>
      <ol className="mt-2 list-decimal space-y-0.5 pl-5 text-xs text-muted">
        <li>
          En GitHub: Settings → Developer settings → Personal access tokens.
        </li>
        <li>
          Fine-grained: elige los repositorios del proyecto y da{" "}
          <span className="font-mono">Contents</span> y{" "}
          <span className="font-mono">Actions</span> en «Read and write» (y{" "}
          <span className="font-mono">Workflows</span> si las tasks pueden
          cambiar archivos de <span className="font-mono">.github/workflows</span>).
        </li>
        <li>
          Clásico: permisos <span className="font-mono">repo</span> y{" "}
          <span className="font-mono">workflow</span>. Si la organización usa
          SSO, autoriza el token para ella.
        </li>
      </ol>
      <form onSubmit={save} className="mt-4 space-y-3">
        <label className="block text-sm">
          <span className="mb-1 flex flex-wrap items-baseline gap-2">
            <span className="font-mono">{TOKEN}</span>
            <span className="text-xs text-muted">
              token de acceso personal (secreto)
            </span>
            {cur && !cur.is_secret && (
              <span className="text-xs text-danger">debe ser secreto</span>
            )}
          </span>
          <input
            className={inputClass}
            type="password"
            autoComplete="off"
            value={token}
            onChange={(e) => setToken(e.target.value)}
            placeholder={cur ? "guardado (escribe para cambiarlo)" : ""}
          />
        </label>
        <div className="flex items-center gap-3">
          <Button type="submit" disabled={busy || !token.trim()}>
            {busy ? "Guardando…" : "Guardar"}
          </Button>
          {saved && (
            <span className="text-xs text-ok">
              Guardado. Pulsa «Probar conexión» para comprobarlo.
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
