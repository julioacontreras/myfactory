// Plan: ver y editar el plan en markdown.
import { useState } from "react";
import Markdown from "react-markdown";
import { useOutletContext } from "react-router";

import { api } from "../api/client";
import type { ProjectContext } from "../components/Layout";
import { Button, Card, ErrorText, inputClass, PageHeader } from "../components/ui";

export function Plan() {
  const { project, reload } = useOutletContext<ProjectContext>();
  const [editing, setEditing] = useState(false);
  const [draft, setDraft] = useState(project.plan_markdown);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  const save = async () => {
    setBusy(true);
    setError(null);
    try {
      await api.updatePlan(project.id, draft);
      await reload();
      setEditing(false);
    } catch (e) {
      setError((e as Error).message);
    } finally {
      setBusy(false);
    }
  };

  return (
    <>
      <PageHeader title="Plan" description="Plan actual del proyecto." />
      <Card
        actions={
          <div className="flex gap-2">
            {editing ? (
              <>
                <Button variant="secondary" onClick={() => setEditing(false)}>
                  Cancelar
                </Button>
                <Button onClick={save} disabled={busy}>
                  Guardar
                </Button>
              </>
            ) : (
              <>
                <Button
                  variant="secondary"
                  onClick={() => {
                    setDraft(project.plan_markdown);
                    setEditing(true);
                  }}
                >
                  Editar
                </Button>
                <Button disabled title="Disponible en la fase 3 (myfactory-code)">
                  Generar
                </Button>
              </>
            )}
          </div>
        }
      >
        {editing ? (
          <textarea
            className={`${inputClass} h-[60vh] font-mono`}
            value={draft}
            onChange={(e) => setDraft(e.target.value)}
          />
        ) : project.plan_markdown ? (
          <article className="prose-sm max-w-none space-y-3 [&_h1]:text-xl [&_h1]:font-semibold [&_h2]:text-lg [&_h2]:font-semibold [&_li]:ml-5 [&_li]:list-disc [&_code]:rounded [&_code]:bg-slate-100 [&_code]:px-1">
            <Markdown>{project.plan_markdown}</Markdown>
          </article>
        ) : (
          <p className="text-sm text-slate-500">Todavía no hay plan. El analizador lo generará, o puedes escribirlo.</p>
        )}
        <ErrorText error={error} />
      </Card>
    </>
  );
}
