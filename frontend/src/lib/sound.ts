// Sound alert when a long step finishes (planning, generating the code,
// extracting the rules): a few short notes with Web Audio, no files. If the
// browser does not allow sound (no interaction with the page), nothing happens.

export type Chime = "done" | "failed";

let ctx: AudioContext | null = null;

/** Notes (Hz) of each alert: rising if it went well, falling if it failed. */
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
    // No Web Audio: no sound.
  }
}

/**
 * Alert when a plan's status changes: when planning finishes and when code
 * generation finishes. Not when it is stopped (a person does that) nor when
 * loading the page with one already finished.
 */
export function planChime(previous: string | undefined, current: string | undefined): Chime | null {
  if (previous === "planning" && current === "proposed") return "done";
  if (previous === "planning" && current === "failed") return "failed";
  if (previous === "running" && current === "done") return "done";
  return null;
}

/** Alert when a rules extraction finishes (not when it is stopped). */
export function extractionChime(previous: string | undefined, current: string | undefined): Chime | null {
  if (previous !== "queued" && previous !== "running") return null;
  if (current === "succeeded") return "done";
  if (current === "failed" || current === "blocked") return "failed";
  return null;
}
