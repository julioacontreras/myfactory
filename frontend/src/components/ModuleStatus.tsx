// Etiqueta del estado de un módulo (nuevo, procesando, listo, parado, error)
// con el paso en curso o el motivo, y el botón para parar si se procesa.
import { MODULE_STATUS, moduleStatus } from "../lib/moduleStatus";
import { Button } from "./ui";

export function ModuleStatusBadge({
  status,
  detail,
  onStop,
  busy = false,
}: {
  status?: string | null;
  detail?: string | null;
  /** Si se da y el módulo se procesa, muestra «Parar». */
  onStop?: () => void;
  busy?: boolean;
}) {
  const s = moduleStatus(status);
  if (!s) return null;
  const { label, style, help } = MODULE_STATUS[s];
  return (
    <span className="inline-flex flex-wrap items-center gap-2">
      <span
        className={`inline-flex items-center gap-1.5 rounded px-1.5 py-0.5 text-xs font-medium ${style}`}
        title={help}
      >
        {s === "processing" && (
          <span className="inline-block h-1.5 w-1.5 animate-pulse rounded-full bg-current" />
        )}
        {label}
      </span>
      {detail && <span className="text-xs text-muted">{detail}</span>}
      {s === "processing" && onStop && (
        <Button
          variant="secondary"
          onClick={onStop}
          disabled={busy}
          title="Para la escritura de sus reglas: se corta el trabajo en curso y no se escribe nada"
        >
          Parar
        </Button>
      )}
    </span>
  );
}
