// Tables: which legacy table (from any DB) fills each service table (a term
// of its vocabulary). The AI proposes it per DB; the user accepts, changes
// or adds.
import { useState } from "react";

import {
  confidenceLabel,
  legacyKey,
  type LinkPair,
} from "./keys";
import {
  linkByLabel,
  setModuleTable,
  type Link,
  type ModuleMigration,
  type TableLink,
} from "../../lib/dbschema";
import { Button, Card, inputClass } from "../ui";

function By({ t }: { t: TableLink }) {
  const by = linkByLabel(t.by);
  return (
    <span className={`rounded px-1.5 py-0.5 text-xs ${by.style}`} title={t.reason || undefined}>
      {by.label}
      {t.by === "ia" ? ` · ${confidenceLabel(t.confidence)}` : ""}
    </span>
  );
}

export function TablesCard({
  mig,
  link,
  setLink,
  suggestions,
  selected,
  onSelect,
  aiRunning,
  onRelink,
}: {
  mig: ModuleMigration;
  link: Link;
  setLink: (l: Link) => void;
  suggestions: TableLink[];
  selected: LinkPair | null;
  onSelect: (p: LinkPair) => void;
  aiRunning: boolean;
  onRelink: () => void;
}) {
  const [from, setFrom] = useState("");
  const [term, setTerm] = useState("");
  const terms = mig.target.terms;
  const termName = (id: string) => terms.find((t) => t.id === id)?.name ?? id;
  const used = new Set(link.tables.map((t) => legacyKey(t.legacy_db ?? "", t.legacy_table)));
  const add = () => {
    const [db = "", table = ""] = from.split("|");
    setLink(setModuleTable(mig, link, db, table, term));
    onSelect({ db, table });
    setFrom("");
    setTerm("");
  };
  const accept = (s: TableLink) => {
    const next = setModuleTable(mig, link, s.legacy_db ?? "", s.legacy_table, s.term);
    // With what the AI proposed (columns included), not what was seeded by name.
    setLink({
      ...next,
      tables: next.tables.map((t) =>
        t.legacy_db === s.legacy_db && t.legacy_table === s.legacy_table ? s : t,
      ),
    });
  };
  return (
    <Card
      title="Tables"
      actions={
        <Button variant="secondary" disabled={aiRunning || mig.databases.length === 0} onClick={onRelink}>
          {aiRunning ? "AI is linking…" : "Link with AI"}
        </Button>
      }
    >
      {terms.length === 0 && (
        <p className="mb-3 rounded-lg border border-warn/40 bg-warn/10 px-3 py-2 text-sm text-warn">
          {mig.module} has no vocabulary: extract its rules first (its
          terms are the service tables).
        </p>
      )}
      {link.tables.length === 0 ? (
        <p className="text-sm text-muted">No legacy table linked to {mig.module}.</p>
      ) : (
        <ul className="divide-y divide-line/60 text-sm">
          {link.tables.map((t) => {
            const db = t.legacy_db ?? "";
            const active = selected?.db === db && selected.table === t.legacy_table;
            return (
              <li
                key={legacyKey(db, t.legacy_table)}
                className={`grid cursor-pointer items-center gap-3 py-2 sm:grid-cols-[1fr_2rem_1fr_auto] ${
                  active ? "bg-primary/5" : ""
                }`}
                onClick={() => onSelect({ db, table: t.legacy_table })}
              >
                <span className="font-mono">
                  {db}.{t.legacy_table}
                </span>
                <span className="text-center text-lg">↔</span>
                <span>
                  <span className="font-mono">
                    {mig.module}.{t.term}
                  </span>{" "}
                  <span className="text-muted">({termName(t.term)})</span>
                </span>
                <span className="flex items-center gap-2">
                  <By t={t} />
                  <span className="text-xs text-muted">{t.columns?.length ?? 0} fields</span>
                  <button
                    type="button"
                    className="text-muted hover:text-danger"
                    aria-label={`Remove ${db}.${t.legacy_table}`}
                    onClick={(e) => {
                      e.stopPropagation();
                      setLink(setModuleTable(mig, link, db, t.legacy_table, null));
                    }}
                  >
                    ✕
                  </button>
                </span>
              </li>
            );
          })}
        </ul>
      )}
      {suggestions.length > 0 && (
        <div className="mt-4">
          <h3 className="mb-1 text-sm font-medium">AI suggestions</h3>
          <ul className="divide-y divide-line/60 text-sm">
            {suggestions.map((s) => (
              <li
                key={legacyKey(s.legacy_db ?? "", s.legacy_table)}
                className="grid items-center gap-3 py-2 sm:grid-cols-[1fr_2rem_1fr_auto]"
              >
                <span className="font-mono text-muted">
                  {s.legacy_db}.{s.legacy_table}
                </span>
                <span className="text-center text-muted">↔</span>
                <span className="font-mono text-muted">
                  {mig.module}.{s.term}
                </span>
                <span className="flex items-center gap-2">
                  <By t={s} />
                  <Button variant="secondary" onClick={() => accept(s)}>
                    Accept
                  </Button>
                </span>
              </li>
            ))}
          </ul>
        </div>
      )}
      <div className="mt-4 grid items-center gap-3 border-t border-line/60 pt-4 sm:grid-cols-[1fr_2rem_1fr_auto]">
        <select
          aria-label="Legacy table"
          className={`${inputClass} font-mono`}
          value={from}
          onChange={(e) => setFrom(e.target.value)}
        >
          <option value="">legacy table…</option>
          {mig.databases.map((d) => (
            <optgroup key={d.name} label={d.name}>
              {[...d.tables]
                .sort(
                  (a, b) =>
                    Number(d.owned.includes(b.id)) - Number(d.owned.includes(a.id)) ||
                    a.id.localeCompare(b.id),
                )
                .map((t) => (
                  <option
                    key={t.id}
                    value={legacyKey(d.name, t.id)}
                    disabled={used.has(legacyKey(d.name, t.id))}
                  >
                    {d.name}.{t.id}
                    {d.owned.includes(t.id) ? " ★ split" : ""}
                  </option>
                ))}
            </optgroup>
          ))}
        </select>
        <span className="text-center text-lg">↔</span>
        <select
          aria-label="Service table"
          className={`${inputClass} font-mono`}
          value={term}
          onChange={(e) => setTerm(e.target.value)}
        >
          <option value="">{mig.module} table…</option>
          {terms.map((t) => {
            const from = link.tables.find((x) => x.term === t.id);
            return (
              <option key={t.id} value={t.id}>
                {mig.module}.{t.id} ({t.name})
                {from ? ` · already from ${from.legacy_db}.${from.legacy_table}` : ""}
              </option>
            );
          })}
        </select>
        <Button disabled={!from || !term} onClick={add}>
          Link
        </Button>
      </div>
      <p className="mt-2 text-xs text-muted">
        ★ split: the table belongs to {mig.module} in its database's split.
        A term comes from a single table: picking one that already comes from another replaces it.
      </p>
    </Card>
  );
}
