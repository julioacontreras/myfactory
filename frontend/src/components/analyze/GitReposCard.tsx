// Repositorios git del proyecto: URL HTTPS, rama y, para uno privado, un
// token de acceso (PAT). El token se guarda cifrado en myfactory-memory y no
// vuelve: aquí solo se ve su principio y su final. Traer uno copia su rama
// (sin historial) en legacy/<nombre>/, como un zip.
import { useState } from "react";
import { useOutletContext } from "react-router";

import { api, type GitRepo, type GitRepoIn, type Import } from "../../api/client";
import { formatDate, shortCommit } from "../../lib/format";
import type { AnalyzeContext } from "../../pages/Analyze";
import { Button, Card, ErrorText, inputClass } from "../ui";
/** Nombre de importación: minúsculas, números y guiones; empieza por una letra. */
export const IMPORT_NAME = /^[a-z][a-z0-9-]{0,39}$/;
const URL_OK = /^https:\/\/[^/@\s]+\/\S+$/;

/** Nombre a partir de la URL: https://github.com/org/Mi_Repo.git → mi-repo. */
export function nameFromUrl(url: string): string {
  const last = url.trim().replace(/\/+$/, "").split("/").pop() ?? "";
  const slug = last
    .replace(/\.git$/i, "")
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^[^a-z]+/, "")
    .replace(/-+$/, "")
    .slice(0, 40);
  return slug;
}

type Draft = GitRepoIn & { editing: string | null };
const EMPTY: Draft = { name: "", url: "", branch: "", username: "", token: "", clear_token: false, editing: null };

function Status({ r }: { r: GitRepo }) {
  if (r.last_error)
    return (
      <span className="text-danger" title={r.last_error}>
        error: {r.last_error.slice(0, 120)}
      </span>
    );
  if (r.last_ok_at)
    return (
      <span className="text-ok">
        ok · {formatDate(r.last_ok_at)}
        {r.last_commit && (
          <>
            {" "}
            · remoto <span className="font-mono">{shortCommit(r.last_commit)}</span>
          </>
        )}
      </span>
    );
  return <span className="text-muted">sin traer</span>;
}

function RepoForm({
  draft,
  setDraft,
  onSave,
  onCancel,
  busy,
  existing,
}: {
  draft: Draft;
  setDraft: (d: Draft) => void;
  onSave: () => void;
  onCancel: () => void;
  busy: boolean;
  /** El repositorio que se edita, si es uno guardado. */
  existing: GitRepo | null;
}) {
  const nameOk = IMPORT_NAME.test(draft.name);
  const urlOk = URL_OK.test(draft.url.trim());
  const set = (patch: Partial<Draft>) => setDraft({ ...draft, ...patch });
  return (
    <div className="space-y-3 rounded-lg border border-line bg-bg/40 p-4">
      <div className="grid gap-3 sm:grid-cols-[1fr_14rem]">
        <div>
          <label className="mb-1 block text-xs text-muted" htmlFor="git-url">
            URL HTTPS
          </label>
          <input
            id="git-url"
            className={`${inputClass} font-mono ${draft.url && !urlOk ? "border-danger" : ""}`}
            placeholder="https://github.com/org/repo"
            value={draft.url}
            onChange={(e) => {
              const url = e.target.value;
              // El nombre sigue a la URL mientras no se haya tocado.
              const follow = !existing && (draft.name === "" || draft.name === nameFromUrl(draft.url));
              set({ url, ...(follow ? { name: nameFromUrl(url) } : {}) });
            }}
          />
          {draft.url && !urlOk && (
            <p className="mt-1 text-xs text-danger">Solo https://, sin usuario ni clave en la URL</p>
          )}
        </div>
        <div>
          <label className="mb-1 block text-xs text-muted" htmlFor="git-name">
            Nombre (carpeta legacy/&lt;nombre&gt;/)
          </label>
          <input
            id="git-name"
            className={`${inputClass} font-mono ${draft.name && !nameOk ? "border-danger" : ""}`}
            value={draft.name}
            maxLength={40}
            disabled={!!existing}
            onChange={(e) => set({ name: e.target.value.toLowerCase() })}
          />
        </div>
      </div>
      <div className="grid gap-3 sm:grid-cols-3">
        <div>
          <label className="mb-1 block text-xs text-muted" htmlFor="git-branch">
            Rama (opcional)
          </label>
          <input
            id="git-branch"
            className={`${inputClass} font-mono`}
            placeholder="la por defecto"
            value={draft.branch ?? ""}
            onChange={(e) => set({ branch: e.target.value })}
          />
        </div>
        <div>
          <label className="mb-1 block text-xs text-muted" htmlFor="git-user">
            Usuario (opcional)
          </label>
          <input
            id="git-user"
            className={inputClass}
            placeholder="x-access-token"
            autoComplete="off"
            value={draft.username ?? ""}
            onChange={(e) => set({ username: e.target.value })}
          />
        </div>
        <div>
          <label className="mb-1 block text-xs text-muted" htmlFor="git-token">
            Token de acceso (PAT)
          </label>
          <input
            id="git-token"
            type="password"
            className={`${inputClass} font-mono`}
            autoComplete="new-password"
            placeholder={existing?.has_token ? `se queda ${existing.token_hint}` : "vacío = repositorio público"}
            value={draft.token ?? ""}
            onChange={(e) => set({ token: e.target.value, clear_token: false })}
          />
          {existing?.has_token && (
            <label className="mt-1 flex items-center gap-2 text-xs text-muted">
              <input
                type="checkbox"
                checked={!!draft.clear_token}
                onChange={(e) => set({ clear_token: e.target.checked, token: "" })}
              />
              Quitar el token guardado
            </label>
          )}
        </div>
      </div>
      <p className="text-xs text-muted">
        El token se guarda cifrado y no se vuelve a enseñar. En GitHub basta un token de solo lectura del contenido del
        repositorio (fine-grained: Contents → Read).
      </p>
      <div className="flex gap-2">
        <Button onClick={onSave} disabled={busy || !nameOk || !urlOk}>
          {busy ? "Guardando…" : existing ? "Guardar cambios" : "Guardar repositorio"}
        </Button>
        <Button variant="secondary" onClick={onCancel} disabled={busy}>
          Cancelar
        </Button>
      </div>
    </div>
  );
}

export function GitReposCard({
  disabled,
  onSynced,
}: {
  /** Hay una importación o un análisis en marcha. */
  disabled: boolean;
  /** El repositorio ya está en legacy/<nombre>/ (con su commit). */
  onSynced: (done: Import) => Promise<void>;
}) {
  const { project, repos, reloadSource, importing, setImporting } = useOutletContext<AnalyzeContext>();
  const [draft, setDraft] = useState<Draft | null>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);

  const run = async (what: string, f: () => Promise<unknown>) => {
    setBusy(what);
    setError(null);
    try {
      await f();
      await reloadSource();
    } catch (e) {
      setError((e as Error).message);
      await reloadSource().catch(() => {});
    } finally {
      setBusy(null);
    }
  };

  const save = () =>
    draft &&
    run("save", async () => {
      const { editing, ...body } = draft;
      const clean: GitRepoIn = { ...body, url: body.url.trim(), branch: body.branch?.trim(), token: body.token?.trim() };
      if (editing) await api.updateGitRepo(project.id, editing, clean);
      else await api.createGitRepo(project.id, clean);
      setDraft(null);
    });

  const sync = (r: GitRepo) =>
    run(`sync:${r.name}`, async () => {
      setImporting("git");
      try {
        const done = await api.syncGitRepo(project.id, r.name);
        await onSynced(done);
      } finally {
        setImporting(null);
      }
    });

  const remove = (r: GitRepo) => {
    if (!confirm(`¿Borrar el repositorio ${r.name}? Lo ya traído a legacy/${r.name}/ se queda.`)) return;
    void run(`delete:${r.name}`, () => api.deleteGitRepo(project.id, r.name));
  };

  const editing = draft?.editing ? (repos.find((r) => r.name === draft.editing) ?? null) : null;

  return (
    <Card
      title="Repositorios git"
      actions={
        !draft && (
          <Button variant="secondary" onClick={() => setDraft(EMPTY)} disabled={busy !== null}>
            Añadir repositorio
          </Button>
        )
      }
    >
      {repos.length === 0 && !draft && (
        <p className="text-sm text-muted">
          Guarda un repositorio (GitHub, GitLab, Bitbucket…) para traer su código directamente, sin zip.
        </p>
      )}
      {repos.length > 0 && (
        <ul className="divide-y divide-line/60">
          {repos.map((r) => {
            const syncing = busy === `sync:${r.name}`;
            return (
              <li key={r.name} className="flex flex-wrap items-center gap-x-4 gap-y-2 py-3 first:pt-0">
                <div className="min-w-0 flex-1">
                  <div className="flex flex-wrap items-baseline gap-x-2">
                    <span className="font-mono font-medium">{r.name}</span>
                    <span className="truncate font-mono text-xs text-muted" title={r.url}>
                      {r.url}
                    </span>
                    {r.branch && <span className="rounded bg-elevated px-1.5 py-0.5 font-mono text-xs">{r.branch}</span>}
                    <span className="text-xs text-muted">
                      {r.has_token ? (
                        <>
                          token <span className="font-mono">{r.token_hint}</span>
                        </>
                      ) : (
                        "público"
                      )}
                    </span>
                  </div>
                  <p className="mt-0.5 text-xs">
                    <Status r={r} />
                  </p>
                </div>
                <div className="flex gap-2">
                  <Button onClick={() => sync(r)} disabled={disabled || busy !== null || importing !== null}>
                    {syncing ? "Trayendo…" : r.import_commit ? "Actualizar y analizar" : "Traer y analizar"}
                  </Button>
                  <Button
                    variant="secondary"
                    onClick={() => run(`test:${r.name}`, () => api.testGitRepo(project.id, r.name))}
                    disabled={busy !== null}
                  >
                    {busy === `test:${r.name}` ? "Probando…" : "Probar"}
                  </Button>
                  <Button
                    variant="secondary"
                    onClick={() =>
                      setDraft({
                        name: r.name,
                        url: r.url,
                        branch: r.branch,
                        username: r.username,
                        token: "",
                        clear_token: false,
                        editing: r.name,
                      })
                    }
                    disabled={busy !== null}
                  >
                    Editar
                  </Button>
                  <Button variant="secondary" onClick={() => remove(r)} disabled={busy !== null}>
                    Borrar
                  </Button>
                </div>
              </li>
            );
          })}
        </ul>
      )}
      {draft && (
        <div className={repos.length > 0 ? "mt-4" : ""}>
          <RepoForm
            draft={draft}
            setDraft={setDraft}
            onSave={save}
            onCancel={() => setDraft(null)}
            busy={busy === "save"}
            existing={editing}
          />
        </div>
      )}
      <ErrorText error={error} />
    </Card>
  );
}
