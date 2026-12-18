// A module's environment variables: its own, which override the project's
// shared ones (Settings → Values) on deployment. Each module is deployed
// separately with its own.
import {
  useCallback,
  useEffect,
  useState,
  type CSSProperties,
  type FormEvent,
} from "react";
import { Link } from "react-router";

import { api, type Value } from "../api/client";
import { formatDate } from "../lib/format";
import { Button, Card, ErrorText, inputClass } from "./ui";

/** Environment variable name: letters, digits and _, not starting with a digit. */
export function envNameError(name: string): string {
  if (!name) return "";
  if (!/^[A-Za-z_][A-Za-z0-9_]*$/.test(name))
    return "Only letters, digits and _, not starting with a digit";
  if (name.startsWith("DEPLOY_"))
    return "DEPLOY_* (the server) belong to the project: set them in Settings";
  return "";
}

export function ModuleValuesCard({
  projectId,
  moduleId,
}: {
  projectId: string;
  moduleId: string;
}) {
  const [values, setValues] = useState<Value[]>([]);
  const [shared, setShared] = useState<Value[]>([]);
  const [form, setForm] = useState({ name: "", value: "", is_secret: false });
  /** Variable being edited (its name does not change). */
  const [editing, setEditing] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  const load = useCallback(async () => {
    const [own, project] = await Promise.all([
      api.listModuleValues(moduleId),
      api.listValues(projectId),
    ]);
    setValues(own);
    setShared(
      project.filter(
        (v) => v.destination === "deploy" && !v.name.startsWith("DEPLOY_"),
      ),
    );
  }, [moduleId, projectId]);
  useEffect(() => {
    load().catch((e: Error) => setError(e.message));
  }, [load]);

  const nameError = envNameError(form.name);
  const save = async (e: FormEvent) => {
    e.preventDefault();
    setError(null);
    try {
      await api.setModuleValue(moduleId, form.name, {
        value: form.value,
        is_secret: form.is_secret,
      });
      setForm({ name: "", value: "", is_secret: false });
      setEditing(null);
      await load();
    } catch (err) {
      setError((err as Error).message);
    }
  };
  const remove = async (name: string) => {
    if (!confirm(`Delete the variable ${name} from this module?`)) return;
    try {
      await api.deleteModuleValue(moduleId, name);
      await load();
    } catch (err) {
      setError((err as Error).message);
    }
  };
  const overridden = new Set(values.map((v) => v.name));
  const edit = (v: Value) => {
    setEditing(v.name);
    // A secret's value is never returned: a new one is typed.
    setForm({
      name: v.name,
      value: v.is_secret ? "" : (v.value ?? ""),
      is_secret: v.is_secret,
    });
  };
  const cancel = () => {
    setEditing(null);
    setForm({ name: "", value: "", is_secret: false });
  };

  return (
    <Card title="Environment variables">
      <p className="mb-3 text-sm text-muted">
        This module's own. On deployment it also gets the project's shared
        ones (
        <Link
          to={`/p/${projectId}/settings`}
          className="text-link hover:underline"
        >
          Settings → Values
        </Link>
        , destination <code>deploy</code>); if one has the same name, the
        module's wins.
      </p>
      {values.length > 0 && (
        <table className="w-full text-left text-sm">
          <thead className="text-xs text-muted">
            <tr>
              <th className="py-2">Name</th>
              <th>Type</th>
              <th>Value</th>
              <th>Changed</th>
              <th />
            </tr>
          </thead>
          <tbody className="divide-y divide-line/60">
            {values.map((v) => (
              <tr key={v.name}>
                <td className="py-2 font-mono">{v.name}</td>
                <td>
                  <span
                    className={`rounded px-1.5 py-0.5 text-xs ${v.is_secret ? "bg-warn/15 text-warn" : "bg-elevated text-muted"}`}
                  >
                    {v.is_secret ? "secret" : "variable"}
                  </span>
                </td>
                <td className="max-w-xs truncate">
                  {v.is_secret ? (
                    <span className="text-muted/60">•••••• (secret)</span>
                  ) : (
                    v.value
                  )}
                </td>
                <td className="text-xs text-muted">
                  {formatDate(v.updated_at)}
                </td>
                <td className="space-x-2 text-right">
                  <Button variant="secondary" onClick={() => edit(v)}>
                    Edit
                  </Button>
                  <Button variant="secondary" onClick={() => remove(v.name)}>
                    Delete
                  </Button>
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      )}
      <form
        onSubmit={save}
        className="mt-4 grid items-start gap-2 sm:grid-cols-[1fr_2fr_auto_auto]"
      >
        <div>
          <input
            className={`${inputClass} font-mono ${nameError ? "border-danger" : ""}`}
            placeholder="NAME"
            value={form.name}
            disabled={editing !== null}
            title={
              editing
                ? "The name cannot change: for another name, create a new variable"
                : undefined
            }
            onChange={(e) => setForm({ ...form, name: e.target.value })}
          />
          {nameError && <p className="mt-1 text-xs text-danger">{nameError}</p>}
        </div>
        <textarea
          className={`${inputClass} min-h-9 font-mono`}
          rows={form.value.includes("\n") ? 4 : 1}
          placeholder={
            editing && form.is_secret
              ? "New value (the current one is not shown)"
              : "Value"
          }
          autoComplete="off"
          spellCheck={false}
          style={
            form.is_secret
              ? ({ WebkitTextSecurity: "disc" } as CSSProperties)
              : undefined
          }
          value={form.value}
          onChange={(e) => setForm({ ...form, value: e.target.value })}
        />
        <label className="flex items-center gap-1 text-sm">
          <input
            type="checkbox"
            checked={form.is_secret}
            onChange={(e) => setForm({ ...form, is_secret: e.target.checked })}
          />
          Secret
        </label>
        <span className="flex gap-2">
          <Button
            type="submit"
            disabled={!form.name || !form.value || nameError !== ""}
          >
            {editing ? "Save changes" : "Add"}
          </Button>
          {editing && (
            <Button type="button" variant="secondary" onClick={cancel}>
              Cancel
            </Button>
          )}
        </span>
      </form>
      {shared.length > 0 && (
        <p className="mt-3 text-xs text-muted">
          Shared ones it also gets:{" "}
          {shared.map((v, i) => (
            <span key={v.name}>
              {i > 0 && ", "}
              <code className={overridden.has(v.name) ? "line-through" : ""}>
                {v.name}
              </code>
            </span>
          ))}
          {overridden.size > 0 && " (struck through: overridden by the module's)"}
        </p>
      )}
      <ErrorText error={error} />
    </Card>
  );
}
