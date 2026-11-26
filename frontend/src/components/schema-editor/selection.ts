// Qué está seleccionado en el editor del schema.
export type Selection =
  | { kind: "table"; table: string }
  | { kind: "column"; table: string; column: string }
  | { kind: "fk"; table: string; fk: number }
  | { kind: "index"; table: string; at: number }
  | { kind: "enum"; id: string }
  | { kind: "enums" }
  | null;
