// Project list and creation of a new one.
import { useEffect, useState, type FormEvent } from "react";
import { Link, useNavigate } from "react-router";

import { api, type Project } from "../api/client";
import { LogoMark } from "../components/Logo";
import { Button, Card, ErrorText, inputClass } from "../components/ui";
import { formatDate, shortCommit } from "../lib/format";

export function Projects() {
  const [projects, setProjects] = useState<Project[] | null>(null);
  const [name, setName] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const navigate = useNavigate();

  const load = () =>
    api
      .listProjects()
      .then((r) => setProjects(r.projects))
      .catch((e: Error) => setError(e.message));

  useEffect(() => {
    void load();
  }, []);

  const create = async (e: FormEvent) => {
    e.preventDefault();
    setBusy(true);
    setError(null);
    try {
      const p = await api.createProject(name.trim());
      navigate(`/p/${p.id}/analyze`);
    } catch (err) {
      setError((err as Error).message);
    } finally {
      setBusy(false);
    }
  };

  const remove = async (p: Project) => {
    if (!confirm(`Delete project ${p.name}? Its workspace, values and graph will be deleted.`)) return;
    try {
      await api.deleteProject(p.id);
      await load();
    } catch (err) {
      setError((err as Error).message);
    }
  };

  return (
    <div className="mx-auto max-w-4xl p-8">
      <header className="mb-8 flex items-center gap-4">
        <LogoMark size={56} />
        <div>
          <h1 className="font-display text-4xl font-semibold tracking-tight">
            <span className="text-fg">My</span>
            <span className="gradient-text-light">Factory</span>
          </h1>
          <p className="mt-1 text-sm text-muted">Software factory: analyze, plan, generate and ship.</p>
        </div>
      </header>
      <div className="space-y-6">
        <Card title="New project">
          <form onSubmit={create} className="flex gap-3">
            <input
              className={inputClass}
              placeholder="Project name"
              value={name}
              maxLength={100}
              onChange={(e) => setName(e.target.value)}
            />
            <Button type="submit" disabled={busy || !name.trim()}>
              Create
            </Button>
          </form>
          <ErrorText error={error} />
        </Card>
        <Card title="Projects">
          {projects === null ? (
            <p className="text-sm text-muted">Loading…</p>
          ) : projects.length === 0 ? (
            <p className="text-sm text-muted">No projects yet.</p>
          ) : (
            <ul className="divide-y divide-line/60">
              {projects.map((p) => (
                <li key={p.id} className="flex items-center justify-between py-3">
                  <Link to={`/p/${p.id}`} className="group">
                    <p className="font-medium group-hover:text-link">{p.name}</p>
                    <p className="text-xs text-muted">
                      <span className="font-mono">{shortCommit(p.head_commit)}</span> · updated{" "}
                      {formatDate(p.updated_at)}
                    </p>
                  </Link>
                  <Button variant="secondary" onClick={() => remove(p)}>
                    Delete
                  </Button>
                </li>
              ))}
            </ul>
          )}
        </Card>
      </div>
    </div>
  );
}
