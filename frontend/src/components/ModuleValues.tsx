// Variables de entorno de un módulo: las suyas, que mandan sobre las
// compartidas del proyecto (Settings → Valores) cuando se despliega. Cada
// módulo se despliega por separado con las suyas.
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

/** Nombre de variable de entorno: letras, números y _, sin empezar por número. */
export function envNameError(name: string): string {
  if (!name) return "";
  if (!/^[A-Za-z_][A-Za-z0-9_]*$/.test(name))
    return "Solo letras, números y _, sin empezar por número";
  if (name.startsWith("DEPLOY_"))
    return "Los DEPLOY_* (el servidor) son del proyecto: van en Settings";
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
  /** Variable que se está editando (su nombre no cambia). */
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
    if (!confirm(`¿Borrar la variable ${name} de este módulo?`)) return;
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
    // El valor de un secreto no vuelve: se escribe uno nuevo.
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
    <Card title="Variables de entorno">
      <p className="mb-3 text-sm text-muted">
        Las de este módulo. Al desplegarlo recibe también las compartidas del
        proyecto (
        <Link
          to={`/p/${projectId}/settings`}
          className="text-link hover:underline"
        >
          Settings → Valores
        </Link>
        , destino <code>deploy</code>); si una se llama igual, manda la del
        módulo.
      </p>
      {values.length > 0 && (
        <table className="w-full text-left text-sm">
          <thead className="text-xs text-muted">
            <tr>
              <th className="py-2">Nombre</th>
              <th>Tipo</th>
              <th>Valor</th>
              <th>Cambiado</th>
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
                    {v.is_secret ? "secreto" : "variable"}
                  </span>
                </td>
                <td className="max-w-xs truncate">
                  {v.is_secret ? (
                    <span className="text-muted/60">•••••• (secreto)</span>
                  ) : (
                    v.value
                  )}
                </td>
                <td className="text-xs text-muted">
                  {formatDate(v.updated_at)}
                </td>
                <td className="space-x-2 text-right">
                  <Button variant="secondary" onClick={() => edit(v)}>
                    Editar
                  </Button>
                  <Button variant="secondary" onClick={() => remove(v.name)}>
                    Borrar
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
            placeholder="NOMBRE"
            value={form.name}
            disabled={editing !== null}
            title={
              editing
                ? "El nombre no cambia: para otro nombre, crea una variable nueva"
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
              ? "Valor nuevo (el actual no se muestra)"
              : "Valor"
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
          Secreto
        </label>
        <span className="flex gap-2">
          <Button
            type="submit"
            disabled={!form.name || !form.value || nameError !== ""}
          >
            {editing ? "Guardar cambios" : "Añadir"}
          </Button>
          {editing && (
            <Button type="button" variant="secondary" onClick={cancel}>
              Cancelar
            </Button>
          )}
        </span>
      </form>
      {shared.length > 0 && (
        <p className="mt-3 text-xs text-muted">
          Compartidas que también recibe:{" "}
          {shared.map((v, i) => (
            <span key={v.name}>
              {i > 0 && ", "}
              <code className={overridden.has(v.name) ? "line-through" : ""}>
                {v.name}
              </code>
            </span>
          ))}
          {overridden.size > 0 && " (tachadas: las sustituye la del módulo)"}
        </p>
      )}
      <ErrorText error={error} />
    </Card>
  );
}
