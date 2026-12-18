// Step flow (Rules → Plan → Code for a module, Configure → Link → Migrate for
// a migration), each step with its state and, under the current step, its
// action. Clicking a step selects its details, which the page shows below; a
// step not reached yet (pending) cannot be selected if `lockPending`.
import { Fragment } from "react";

import type { Stage, StageState } from "../lib/moduleFlow";
import { Button, Card } from "./ui";

export type FlowAction = {
  label: string;
  onClick: () => void;
  disabled?: boolean;
  title?: string;
  variant?: "primary" | "secondary";
};

const STATE_HELP: Record<StageState, string> = {
  pending: "Not yet",
  todo: "Your turn",
  running: "Running",
  done: "Done",
  error: "Failed",
};

function Node({ state }: { state: StageState }) {
  const base = "flex size-12 items-center justify-center rounded-full border-2 transition-colors";
  switch (state) {
    case "done":
      return (
        <span className={`${base} border-ok bg-ok text-bg`}>
          <svg viewBox="0 0 24 24" className="size-6" fill="none" stroke="currentColor" strokeWidth={3}>
            <path d="M5 12.5l4.5 4.5L19 7.5" strokeLinecap="round" strokeLinejoin="round" />
          </svg>
        </span>
      );
    case "todo":
      return <span className={`${base} border-primary bg-primary shadow-[0_0_0_6px] shadow-primary/20`} />;
    case "running":
      return (
        <span className={`${base} relative border-line`}>
          <span className="absolute -inset-0.5 animate-spin rounded-full border-2 border-transparent border-t-link" />
          <span className="size-3 rounded-full bg-link" />
        </span>
      );
    case "error":
      return (
        <span className={`${base} border-danger bg-danger/15 text-lg font-bold text-danger`}>!</span>
      );
    default:
      return <span className={`${base} border-line bg-transparent`} />;
  }
}

function Arrow({ active }: { active: boolean }) {
  const color = active ? "text-ok" : "text-line";
  return (
    <div className={`mt-[61px] flex min-w-8 flex-1 items-center px-3 ${color}`} aria-hidden>
      <span className="h-0.5 flex-1 bg-current" />
      <svg viewBox="0 0 10 10" className="-ml-px size-3.5" fill="currentColor">
        <path d="M0 0L10 5L0 10z" />
      </svg>
    </div>
  );
}

function StageColumn<Id extends string>({
  stage,
  selected,
  locked,
  onSelect,
  action,
}: {
  stage: Stage<Id>;
  selected: boolean;
  locked: boolean;
  onSelect: () => void;
  action: FlowAction | null;
}) {
  return (
    <div className="flex w-40 shrink-0 flex-col items-center text-center">
      <button
        type="button"
        onClick={onSelect}
        disabled={locked}
        aria-pressed={selected}
        title={
          locked
            ? `${STATE_HELP[stage.state]}: ${stage.detail}`
            : `${STATE_HELP[stage.state]}. See the details of ${stage.label}`
        }
        className={`flex flex-col items-center gap-2 rounded-xl px-4 py-2 transition-colors enabled:hover:bg-elevated disabled:cursor-not-allowed ${selected ? "bg-elevated" : ""}`}
      >
        <span className={`text-lg ${stage.state === "pending" ? "text-muted" : "font-medium"}`}>{stage.label}</span>
        <Node state={stage.state} />
      </button>
      <p
        className={`mt-1 min-h-5 text-xs ${stage.state === "error" ? "text-danger" : "text-muted"}`}
        aria-live="polite"
      >
        {stage.detail}
      </p>
      {action && (
        <Button
          className="mt-3 w-full"
          variant={action.variant ?? "primary"}
          onClick={action.onClick}
          disabled={action.disabled}
          title={action.title}
        >
          {action.label}
        </Button>
      )}
    </div>
  );
}

export function ModuleFlow<Id extends string>({
  flow,
  selected,
  onSelect,
  action,
  label = "Module generation flow",
  lockPending = false,
}: {
  flow: { stages: Stage<Id>[]; current: Id };
  selected: Id;
  onSelect: (id: Id) => void;
  /** Action of the current step (`flow.current`), or null if there is none. */
  action: FlowAction | null;
  label?: string;
  /** Steps not reached yet cannot be selected. */
  lockPending?: boolean;
}) {
  return (
    <Card>
      <div
        className="overflow-x-auto rounded-lg bg-[radial-gradient(var(--color-line)_1px,transparent_1px)] [background-size:24px_24px] px-2 py-6"
        role="group"
        aria-label={label}
      >
        <div className="mx-auto flex max-w-4xl items-start">
          {flow.stages.map((stage, i) => (
            <Fragment key={stage.id}>
              {i > 0 && <Arrow active={flow.stages[i - 1]!.state === "done"} />}
              <StageColumn
                stage={stage}
                selected={selected === stage.id}
                locked={lockPending && stage.state === "pending"}
                onSelect={() => onSelect(stage.id)}
                action={stage.id === flow.current ? action : null}
              />
            </Fragment>
          ))}
        </div>
      </div>
    </Card>
  );
}
