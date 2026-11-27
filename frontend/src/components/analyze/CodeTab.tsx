// Code: lo necesario para empezar a crear los módulos. Las propuestas del
// último análisis; al crearlas se sigue en Code → Modules.
import { Link, useOutletContext } from "react-router";

import type { AnalyzeContext } from "../../pages/Analyze";
import { ProposedModules } from "../ProposedModules";
import { Card } from "../ui";

export function CodeTab() {
  const { project, report, modules, reload, reloadModules, selectModule, tabUrl } = useOutletContext<AnalyzeContext>();

  if (!report)
    return (
      <Card title="Módulos propuestos">
        <p className="text-sm text-muted">
          Las propuestas salen del análisis.{" "}
          <Link className="text-link hover:underline" to={tabUrl("analysis")}>
            Analiza el código
          </Link>{" "}
          primero.
        </p>
      </Card>
    );

  if (!report.proposed_modules?.length)
    return (
      <Card title="Módulos propuestos">
        <p className="text-sm text-muted">
          El análisis no propone módulos. Puedes crearlos a mano en{" "}
          <Link className="text-link hover:underline" to={`/p/${project.id}/code/modules`}>
            Code → Modules
          </Link>
          .
        </p>
      </Card>
    );

  return (
    <ProposedModules
      projectId={project.id}
      analysisId={report.analysis_id}
      proposed={report.proposed_modules}
      modules={modules}
      onCreated={async (created) => {
        await reloadModules();
        await reload();
        if (created[0]) selectModule(created[0].id);
      }}
    />
  );
}
