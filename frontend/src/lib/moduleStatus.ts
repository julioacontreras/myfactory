// Estado de un módulo mientras se crea: sale de la última escritura de sus
// reglas (myfactory-analyzer). Lo calcula la API en el listado de módulos.

export type ModuleStatus = "new" | "processing" | "done" | "stopped" | "failed" | "imported";

export const MODULE_STATUS: Record<
  ModuleStatus,
  { label: string; style: string; help: string }
> = {
  new: {
    label: "Nuevo",
    style: "bg-elevated text-muted",
    help: "Sus reglas aún no se han escrito",
  },
  processing: {
    label: "Procesando",
    style: "bg-primary/15 text-link",
    help: "Se están escribiendo sus reglas",
  },
  done: {
    label: "Listo",
    style: "bg-ok/15 text-ok",
    help: "Sus reglas están escritas: revísalas y apruébalas para generar",
  },
  stopped: {
    label: "Parado",
    style: "bg-warn/15 text-warn",
    help: "Se paró la escritura de sus reglas: puedes lanzarla de nuevo",
  },
  failed: {
    label: "Error",
    style: "bg-danger/15 text-danger",
    help: "La escritura de sus reglas falló",
  },
  imported: {
    label: "Importado",
    style: "bg-ok/15 text-ok",
    help: "Conserva el código de su legacy, sin migrar: solo se prepara su despliegue",
  },
};

/** El estado que manda la API, o `null` si no lo sabe (el analizador no respondió). */
export function moduleStatus(
  status: string | null | undefined,
): ModuleStatus | null {
  return status && status in MODULE_STATUS ? (status as ModuleStatus) : null;
}

/** Hay algún módulo procesándose: la lista se refresca sola. */
export function anyProcessing(modules: { status?: string | null }[]): boolean {
  return modules.some((m) => m.status === "processing");
}
