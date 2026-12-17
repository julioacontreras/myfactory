// Telegram (Messenger): valores del proyecto para avisar en un grupo cuando
// una task del tablero termina o se bloquea, y un mensaje de prueba.
import { useEffect, useState, type FormEvent } from "react";

import { api, type JiraCheck, type Value } from "../api/client";
import { Button, Card, ErrorText, inputClass } from "./ui";

/** Valores de Telegram: nombre, si debe ser secreto y qué es. */
export const TELEGRAM_VALUES: {
  name: string;
  secret: boolean;
  help: string;
}[] = [
  {
    name: "TELEGRAM_BOT_TOKEN",
    secret: true,
    help: "token del bot, lo da @BotFather (secreto)",
  },
  {
    name: "TELEGRAM_CHAT_ID",
    secret: false,
    help: "id del grupo, un número negativo como -1001234567890",
  },
];

export function TelegramCard({
  projectId,
  values,
  onSaved,
}: {
  projectId: string;
  values: Value[];
  onSaved: () => Promise<void>;
}) {
  const byName = new Map(values.map((v) => [v.name, v]));
  const [form, setForm] = useState<Record<string, string>>({});
  const [busy, setBusy] = useState(false);
  const [testing, setTesting] = useState(false);
  const [saved, setSaved] = useState(false);
  const [check, setCheck] = useState<JiraCheck | null>(null);
  const [error, setError] = useState<string | null>(null);

  // Los valores en claro se rellenan; los secretos no se pueden leer.
  useEffect(() => {
    setForm(
      Object.fromEntries(
        TELEGRAM_VALUES.map((d) => {
          const cur = values.find((x) => x.name === d.name);
          return [d.name, cur && !cur.is_secret ? (cur.value ?? "") : ""];
        }),
      ),
    );
  }, [values]);

  const configured = TELEGRAM_VALUES.every((d) => byName.has(d.name));

  const save = async (e: FormEvent) => {
    e.preventDefault();
    setBusy(true);
    setError(null);
    setSaved(false);
    setCheck(null);
    try {
      for (const d of TELEGRAM_VALUES) {
        const value = (form[d.name] ?? "").trim();
        const cur = byName.get(d.name);
        if (!value || (cur && !cur.is_secret && cur.value === value)) continue;
        await api.setValue(projectId, d.name, {
          value,
          is_secret: d.secret,
          destination: "telegram",
          environment: "",
        });
      }
      await onSaved();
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
      setCheck(await api.testTelegram(projectId));
    } catch (err) {
      setError((err as Error).message);
    } finally {
      setTesting(false);
    }
  };

  return (
    <Card
      title="Telegram"
      actions={
        <Button
          variant="secondary"
          onClick={test}
          disabled={testing || !configured}
        >
          {testing ? "Enviando…" : "Enviar mensaje de prueba"}
        </Button>
      }
    >
      <p className="text-sm text-muted">
        Avisa en un grupo de Telegram cuando una task del tablero se resuelve
        (✅) o se bloquea (⛔), con el issue de Jira y el motivo. Sin estos
        valores no se envía nada.
      </p>
      <ol className="mt-2 list-decimal space-y-0.5 pl-5 text-xs text-muted">
        <li>
          En Telegram, habla con <span className="font-mono">@BotFather</span>,
          envía <span className="font-mono">/newbot</span> y copia el token.
        </li>
        <li>
          Añade el bot al grupo (por ejemplo, el de QA) y escribe un mensaje en
          el grupo.
        </li>
        <li>
          Abre{" "}
          <span className="font-mono">
            https://api.telegram.org/bot&lt;token&gt;/getUpdates
          </span>{" "}
          y copia el <span className="font-mono">chat.id</span> del grupo
          (empieza por «-»).
        </li>
      </ol>
      <form onSubmit={save} className="mt-4 space-y-3">
        {TELEGRAM_VALUES.map((d) => {
          const cur = byName.get(d.name);
          return (
            <label key={d.name} className="block text-sm">
              <span className="mb-1 flex flex-wrap items-baseline gap-2">
                <span className="font-mono">{d.name}</span>
                <span className="text-xs text-muted">{d.help}</span>
                {cur && d.secret && !cur.is_secret && (
                  <span className="text-xs text-danger">debe ser secreto</span>
                )}
              </span>
              <input
                className={inputClass}
                type={d.secret ? "password" : "text"}
                autoComplete="off"
                value={form[d.name] ?? ""}
                onChange={(e) => setForm({ ...form, [d.name]: e.target.value })}
                placeholder={
                  d.secret && cur ? "guardado (escribe para cambiarlo)" : ""
                }
              />
            </label>
          );
        })}
        <div className="flex items-center gap-3">
          <Button type="submit" disabled={busy}>
            {busy ? "Guardando…" : "Guardar"}
          </Button>
          {saved && (
            <span className="text-xs text-ok">
              Guardado. Pulsa «Enviar mensaje de prueba» para comprobarlo.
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
