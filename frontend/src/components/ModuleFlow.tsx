// Flujo de un módulo: Rules → Plan → Code, cada paso con su estado y, bajo el
// paso en curso, su acción. Pulsar un paso elige sus detalles, que la página
// muestra debajo.
import { Fragment } from "react";

import type { Flow, Stage, StageId, StageState } from "../lib/moduleFlow";
import { Button, Card } from "./ui";

export type FlowAction = {
  label: string;
  onClick: () => void;
  disabled?: boolean;
  title?: string;
  variant?: "primary" | "secondary";
};

const STATE_HELP: Record<StageState, string> = {
  pending: "Aún no toca",
  todo: "Te toca",
  running: "En marcha",
  done: "Hecho",
  error: "Con error",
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

function StageColumn({
  stage,
  selected,
  onSelect,
  action,
}: {
  stage: Stage;
  selected: boolean;
  onSelect: () => void;
  action: FlowAction | null;
}) {
  return (
    <div className="flex w-40 shrink-0 flex-col items-center text-center">
      <button
        type="button"
        onClick={onSelect}
        aria-pressed={selected}
        title={`${STATE_HELP[stage.state]}. Ver los detalles de ${stage.label}`}
        className={`flex flex-col items-center gap-2 rounded-xl px-4 py-2 transition-colors hover:bg-elevated ${selected ? "bg-elevated" : ""}`}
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

export function ModuleFlow({
  flow,
  selected,
  onSelect,
  action,
}: {
  flow: Flow;
  selected: StageId;
  onSelect: (id: StageId) => void;
  /** Acción del paso en curso (`flow.current`), o null si no hay ninguna. */
  action: FlowAction | null;
}) {
  return (
    <Card>
      <div
        className="overflow-x-auto rounded-lg bg-[radial-gradient(var(--color-line)_1px,transparent_1px)] [background-size:24px_24px] px-2 py-6"
        role="group"
        aria-label="Flujo de generación del módulo"
      >
        <div className="mx-auto flex max-w-4xl items-start">
          {flow.stages.map((stage, i) => (
            <Fragment key={stage.id}>
              {i > 0 && <Arrow active={flow.stages[i - 1]!.state === "done"} />}
              <StageColumn
                stage={stage}
                selected={selected === stage.id}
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
