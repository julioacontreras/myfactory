// Import a module as is: its code arrives in a zip and goes straight to its
// folder, without legacy/ or migration (it has no rules and is not generated). On
// import its folder is analyzed and its Docker is prepared for Ship.
import { useState, type FormEvent } from "react";

import { api, type Module, type ModuleKind } from "../api/client";
import { MODULE_KIND_LABEL, moduleNameError } from "../lib/report";
import { Button, Card, ErrorText, inputClass } from "./ui";

const KINDS = Object.entries(MODULE_KIND_LABEL) as [ModuleKind, string][];

export function ImportModuleCard({
  projectId,
  modules,
  onImported,
}: {
  projectId: string;
  /** Modules that already exist (their names cannot be repeated). */
  modules: Module[];
  onImported: (module: Module) => Promise<void> | void;
}) {
  const [name, setName] = useState("");
  const [kind, setKind] = useState<ModuleKind>("api");
  const [file, setFile] = useState<File | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  // The file input is uncontrolled: it is reset by changing its key.
  const [fileKey, setFileKey] = useState(0);

  const nameError = name
    ? moduleNameError(
        name,
        modules.map((m) => m.name),
      )
    : "";

  const submit = async (e: FormEvent) => {
    e.preventDefault();
    if (!file || !name || nameError) return;
    setBusy(true);
    setError(null);
    try {
      const r = await api.importModule(projectId, name, kind, file);
      setName("");
      setFile(null);
      setFileKey((k) => k + 1);
      if (r.modules[0]) await onImported(r.modules[0]);
    } catch (err) {
      setError((err as Error).message);
    } finally {
      setBusy(false);
    }
  };

  return (
    <Card title="Import module (without migrating)">
      <form
        onSubmit={submit}
        className="grid items-start gap-3 sm:grid-cols-[1fr_12rem_auto]"
      >
        <div>
          <label className="mb-1 block text-xs text-muted" htmlFor="import-module-name">
            Name
          </label>
          <input
            id="import-module-name"
            className={`${inputClass} font-mono ${nameError ? "border-danger" : ""}`}
            placeholder="for example, web or api-payments"
            value={name}
            maxLength={40}
            required
            onChange={(e) => setName(e.target.value.toLowerCase())}
          />
          {nameError && <p className="mt-1 text-xs text-danger">{nameError}</p>}
        </div>
        <div>
          <label className="mb-1 block text-xs text-muted" htmlFor="import-module-kind">
            Type
          </label>
          <select
            id="import-module-kind"
            className={inputClass}
            value={kind}
            onChange={(e) => setKind(e.target.value as ModuleKind)}
          >
            {KINDS.map(([k, label]) => (
              <option key={k} value={k}>
                {label}
              </option>
            ))}
          </select>
        </div>
        <Button
          type="submit"
          className="sm:mt-5"
          disabled={busy || !file || !name || nameError !== ""}
        >
          {busy ? "Importing…" : "Import"}
        </Button>
        <div className="sm:col-span-3">
          <label className="mb-1 block text-xs text-muted" htmlFor="import-module-file">
            Module code (.zip)
          </label>
          <input
            key={fileKey}
            id="import-module-file"
            type="file"
            accept=".zip,application/zip"
            className="text-sm"
            onChange={(e) => setFile(e.target.files?.[0] ?? null)}
          />
        </div>
      </form>
      <p className="mt-3 text-xs text-muted">
        The zip is the module's code and stays as is in its folder: it does not go through legacy/, no rules are extracted and
        no new code is generated. On import its folder is analyzed and its Docker is prepared to deploy it in Ship.
      </p>
      <ErrorText error={error} />
    </Card>
  );
}
