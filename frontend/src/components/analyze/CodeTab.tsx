// Code: what is needed to start creating the modules. The proposals from the
// latest analysis; once created, continue in Code → Modules.
import { Link, useOutletContext } from "react-router";

import type { AnalyzeContext } from "../../pages/Analyze";
import { ProposedModules } from "../ProposedModules";
import { Card } from "../ui";

export function CodeTab() {
  const { project, report, modules, reload, reloadModules, selectModule, tabUrl } = useOutletContext<AnalyzeContext>();

  if (!report)
    return (
      <Card title="Proposed modules">
        <p className="text-sm text-muted">
          Proposals come from the analysis.{" "}
          <Link className="text-link hover:underline" to={tabUrl("analysis")}>
            Analyze the code
          </Link>{" "}
          first.
        </p>
      </Card>
    );

  if (!report.proposed_modules?.length)
    return (
      <Card title="Proposed modules">
        <p className="text-sm text-muted">
          The analysis proposes no modules. You can create them manually in{" "}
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
