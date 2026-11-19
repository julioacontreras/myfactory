import { describe, expect, it } from "vitest";

import type { ModuleRules, RulesExtraction } from "../api/client";
import {
  decisions,
  dependencies,
  extracting,
  extractionSummary,
  needsApproval,
  operations,
  rulesOf,
  screens,
  terms,
  uncovered,
} from "./rules";

const extraction = (status: string, report: Record<string, unknown> | null = null, error = ""): RulesExtraction =>
  ({ id: "e1", module_id: "m1", status, error, report, cost_micros_usd: 0, tokens_read: 1_180_000, tokens_written: 42_500 }) as unknown as RulesExtraction;

const rules = (files: Record<string, unknown>, approved = false, ext: RulesExtraction | null = null): ModuleRules =>
  ({ module_id: "m1", commit: "abc", files, approved, extraction: ext }) as unknown as ModuleRules;

const shop = rules({
  vocabulary: {
    terms: [
      {
        id: "order",
        name: "Pedido",
        status: "extracted",
        attributes: [
          { id: "total", type: "decimal" },
          { id: "lines", type: "ref", ref: "order_line", many: true },
        ],
        trace: [{ file: "legacy/shop/Order.php", line: 4, fact: "type:1" }],
      },
    ],
  },
  rules: {
    rules: [
      {
        id: "R-001",
        kind: "prohibition",
        statement: "No por debajo del mínimo.",
        condition: "order.total < settings.min",
        applies_to: ["ConfirmOrder"],
        status: "needs_review",
        confidence: "medium",
        trace: [],
      },
    ],
  },
  decisions: {
    decisions: [
      {
        id: "D-001",
        name: "Descuento",
        hit_policy: "unique",
        inputs: [{ id: "tier", expression: "order.customer.tier" }],
        outputs: [{ id: "rate" }],
        rows: [{ inputs: ['"gold"'], outputs: ["0.1"] }],
      },
    ],
  },
  operations: { operations: [{ id: "ConfirmOrder", kind: "command", rules: ["R-001"], errors: [{ id: "E", description: "x" }] }] },
});

describe("rules", () => {
  it("lee los ficheros aunque falten campos", () => {
    expect(terms(shop)[0]!.attributes[1]).toEqual({ id: "lines", type: "ref", ref: "order_line", values: [], many: true });
    expect(rulesOf(shop)[0]!.condition).toBe("order.total < settings.min");
    expect(decisions(shop)[0]!.rows[0]!.inputs).toEqual(['"gold"']);
    expect(operations(shop)[0]!.decisions).toEqual([]);
    expect(terms(rules({}))).toEqual([]);
    expect(rulesOf(rules({ rules: "no es JSON" }))).toEqual([]);
  });

  it("lee las pantallas", () => {
    const web = rules({
      screens: {
        screens: [
          {
            id: "checkout",
            name: "Confirmar",
            fields: [{ id: "total", label: "Total", term: "order.total", rules: ["R-001"] }],
            actions: [{ id: "ok", label: "Confirmar", operation: "api/ConfirmOrder" }],
          },
        ],
      },
    });
    expect(screens(web)[0]!.fields[0]!.rules).toEqual(["R-001"]);
    expect(screens(web)[0]!.actions[0]!.navigates_to).toBeUndefined();
    expect(screens(rules({}))).toEqual([]);
  });

  it("resume la extracción", () => {
    expect(extractionSummary(null)).toBe("Sin extraer todavía.");
    expect(extractionSummary(extraction("blocked", null, "sin clave"))).toBe("Bloqueada para revisión: sin clave");
    const done = extraction("succeeded", {
      counts: { terms: 3, operations: 2, rules: 5, decisions: 1 },
      needs_review: 2,
      coverage: { percent: 87.5, uncovered: [{ id: "branch:9", file: "legacy/a.php", line: 3, kind: "branch", summary: "if x" }] },
    });
    expect(extractionSummary(done)).toBe(
      "3 términos, 2 operaciones, 5 reglas, 1 decisiones. 2 para revisar. Cobertura de la lógica: 87.5 %. Uso: 1,2 M tokens (43 k escritos).",
    );
    expect(uncovered(done)).toEqual([{ id: "branch:9", file: "legacy/a.php", line: 3, kind: "branch", summary: "if x" }]);
    const withTables = extraction("succeeded", {
      counts: { terms: 1, operations: 0, rules: 0, decisions: 0 },
      needs_review: 0,
      coverage: { percent: 100 },
      legacy_tables: { total: 3, with_term: 2, missing: ["public.audit"], dropped: [] },
    });
    expect(extractionSummary(withTables)).toContain("Tablas legacy: 2 de 3 con término (faltan public.audit).");
  });

  it("sabe si hay que aprobar o si sigue extrayendo", () => {
    expect(needsApproval(shop)).toBe(true);
    expect(needsApproval(rules(shop.files as Record<string, unknown>, true))).toBe(false);
    expect(needsApproval(rules({}))).toBe(false);
    expect(extracting(rules({}, false, extraction("running")))).toBe(true);
    expect(extracting(rules({}, false, extraction("succeeded", {})))).toBe(false);
  });
});

describe("dependencias", () => {
  it("lee las de operations.json", () => {
    const r = rules({
      operations: {
        operations: [],
        dependencies: [
          { id: "pedidos", kind: "module", target: "PedidosService", via: "grpc", module: "pedidos", used_by: ["Checkout"], description: "d" },
          { id: "payment_service", kind: "pending", target: "PaymentService", via: "grpc", description: "p" },
        ],
      },
    });
    const ds = dependencies(r);
    expect(ds.map((d) => d.kind)).toEqual(["module", "pending"]);
    expect(ds[0]!.used_by).toEqual(["Checkout"]);
    expect(ds[1]!.module).toBeUndefined();
    expect(dependencies(rules({}))).toEqual([]);
  });
});
