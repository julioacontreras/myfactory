// Shared keys and labels for the migration area.

/** A linked legacy table: its DB and its id (`public.users`). */
export type LinkPair = { db: string; table: string };

/** Key for `db.table` (in a select and in lists). */
export const legacyKey = (db: string, table: string) => `${db}|${table}`;

const CONFIDENCE: Record<string, string> = { high: "high", medium: "medium", low: "low" };
export const confidenceLabel = (c: string) => CONFIDENCE[c] ?? c;
