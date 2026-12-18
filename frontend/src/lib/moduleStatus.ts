// State of a module while it is being created: it comes from the latest write
// of its rules (myfactory-analyzer). The API computes it in the module list.

export type ModuleStatus = "new" | "processing" | "done" | "stopped" | "failed" | "imported";

export const MODULE_STATUS: Record<
  ModuleStatus,
  { label: string; style: string; help: string }
> = {
  new: {
    label: "New",
    style: "bg-elevated text-muted",
    help: "Its rules have not been written yet",
  },
  processing: {
    label: "Processing",
    style: "bg-primary/15 text-link",
    help: "Its rules are being written",
  },
  done: {
    label: "Ready",
    style: "bg-ok/15 text-ok",
    help: "Its rules are written: review and approve them to generate",
  },
  stopped: {
    label: "Stopped",
    style: "bg-warn/15 text-warn",
    help: "Writing its rules was stopped: you can start it again",
  },
  failed: {
    label: "Error",
    style: "bg-danger/15 text-danger",
    help: "Writing its rules failed",
  },
  imported: {
    label: "Imported",
    style: "bg-ok/15 text-ok",
    help: "Keeps its legacy code, not migrated: only its deployment is prepared",
  },
};

/** The state the API sends, or `null` if unknown (the analyzer did not answer). */
export function moduleStatus(
  status: string | null | undefined,
): ModuleStatus | null {
  return status && status in MODULE_STATUS ? (status as ModuleStatus) : null;
}

/** Some module is processing: the list refreshes itself. */
export function anyProcessing(modules: { status?: string | null }[]): boolean {
  return modules.some((m) => m.status === "processing");
}
