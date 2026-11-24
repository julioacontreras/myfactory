// Claves y etiquetas comunes del área de migración.

/** Una tabla legacy enlazada: su BD y su id (`public.users`). */
export type LinkPair = { db: string; table: string };

/** Clave de `db.tabla` (en un select y en listas). */
export const legacyKey = (db: string, table: string) => `${db}|${table}`;

const CONFIDENCE: Record<string, string> = { high: "alta", medium: "media", low: "baja" };
export const confidenceLabel = (c: string) => CONFIDENCE[c] ?? c;
