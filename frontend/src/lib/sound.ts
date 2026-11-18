// Aviso sonoro al terminar un paso largo (planificar, generar el código,
// extraer las reglas): unas notas cortas con Web Audio, sin ficheros. Si el
// navegador no deja sonar (sin interacción con la página), no pasa nada.

export type Chime = "done" | "failed";

let ctx: AudioContext | null = null;

/** Notas (Hz) de cada aviso: sube si fue bien, baja si falló. */
const NOTES: Record<Chime, number[]> = {
  done: [660, 880, 1320],
  failed: [520, 390],
};

export function playChime(kind: Chime = "done"): void {
  try {
    ctx ??= new AudioContext();
    if (ctx.state === "suspended") void ctx.resume();
    const start = ctx.currentTime + 0.02;
    NOTES[kind].forEach((freq, i) => {
      const at = start + i * 0.16;
      const osc = ctx!.createOscillator();
      const gain = ctx!.createGain();
      osc.type = "sine";
      osc.frequency.value = freq;
      gain.gain.setValueAtTime(0.0001, at);
      gain.gain.exponentialRampToValueAtTime(0.25, at + 0.02);
      gain.gain.exponentialRampToValueAtTime(0.0001, at + 0.35);
      osc.connect(gain).connect(ctx!.destination);
      osc.start(at);
      osc.stop(at + 0.4);
    });
  } catch {
    // Sin Web Audio: sin sonido.
  }
}

/**
 * Aviso al cambiar el estado de un plan: al terminar de planificar y al
 * terminar de generar el código. No al pararlo (eso lo hace una persona) ni
 * al cargar la página con uno ya terminado.
 */
export function planChime(previous: string | undefined, current: string | undefined): Chime | null {
  if (previous === "planning" && current === "proposed") return "done";
  if (previous === "planning" && current === "failed") return "failed";
  if (previous === "running" && current === "done") return "done";
  return null;
}

/** Aviso al terminar una extracción de reglas (no al pararla). */
export function extractionChime(previous: string | undefined, current: string | undefined): Chime | null {
  if (previous !== "queued" && previous !== "running") return null;
  if (current === "succeeded") return "done";
  if (current === "failed" || current === "blocked") return "failed";
  return null;
}
