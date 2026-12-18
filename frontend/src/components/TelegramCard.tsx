// Telegram (Messenger): project values to notify a group when a board task
// finishes or gets blocked, and a test message.
import { useEffect, useState, type FormEvent } from "react";

import { api, type JiraCheck, type Value } from "../api/client";
import { Button, Card, ErrorText, inputClass } from "./ui";

/** Telegram values: name, whether it must be secret and what it is. */
export const TELEGRAM_VALUES: {
  name: string;
  secret: boolean;
  help: string;
}[] = [
  {
    name: "TELEGRAM_BOT_TOKEN",
    secret: true,
    help: "bot token, given by @BotFather (secret)",
  },
  {
    name: "TELEGRAM_CHAT_ID",
    secret: false,
    help: "group id, a negative number like -1001234567890",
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

  // Plain values are filled in; secrets cannot be read back.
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
          {testing ? "Sending…" : "Send test message"}
        </Button>
      }
    >
      <p className="text-sm text-muted">
        Notifies a Telegram group when a board task is resolved (✅) or
        blocked (⛔), with the Jira issue and the reason. Without these values
        nothing is sent.
      </p>
      <ol className="mt-2 list-decimal space-y-0.5 pl-5 text-xs text-muted">
        <li>
          In Telegram, talk to <span className="font-mono">@BotFather</span>,
          send <span className="font-mono">/newbot</span> and copy the token.
        </li>
        <li>
          Add the bot to the group (for example, the QA one) and post a message
          in the group.
        </li>
        <li>
          Open{" "}
          <span className="font-mono">
            https://api.telegram.org/bot&lt;token&gt;/getUpdates
          </span>{" "}
          and copy the group's <span className="font-mono">chat.id</span>
          (it starts with "-").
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
                  <span className="text-xs text-danger">must be secret</span>
                )}
              </span>
              <input
                className={inputClass}
                type={d.secret ? "password" : "text"}
                autoComplete="off"
                value={form[d.name] ?? ""}
                onChange={(e) => setForm({ ...form, [d.name]: e.target.value })}
                placeholder={
                  d.secret && cur ? "saved (type to change it)" : ""
                }
              />
            </label>
          );
        })}
        <div className="flex items-center gap-3">
          <Button type="submit" disabled={busy}>
            {busy ? "Saving…" : "Save"}
          </Button>
          {saved && (
            <span className="text-xs text-ok">
              Saved. Click "Send test message" to check it.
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
