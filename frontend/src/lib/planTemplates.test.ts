import { describe, expect, it } from "vitest";

import { LOGS_LINE, isUntouchedTemplate, planIsBlank, planTemplate, withoutComments } from "./planTemplates";

describe("plantillas del plan", () => {
  it("hay una por tipo, con el nombre del módulo", () => {
    expect(planTemplate("frontend", "web")).toMatch(/^# Plan de web/);
    expect(planTemplate("frontend", "web")).toContain("## Pantallas");
    expect(planTemplate("api", "tienda")).toContain("## Recursos y endpoints");
    expect(planTemplate("service", "pagos")).toContain("## Qué hace cada operación");
    expect(planTemplate("service", " ")).toMatch(/^# Plan de el módulo/);
  });

  it("las api y los servicios internos traen la línea de logs; el frontend no", () => {
    expect(planTemplate("api", "tienda")).toContain(`- ${LOGS_LINE}`);
    expect(planTemplate("service", "pagos")).toContain(`- ${LOGS_LINE}`);
    expect(planTemplate("frontend", "web")).not.toContain(LOGS_LINE);
  });

  it("una plantilla sin rellenar está en blanco", () => {
    for (const kind of ["frontend", "api", "service"] as const) {
      const t = planTemplate(kind, "x");
      expect(planIsBlank(t)).toBe(true);
      expect(isUntouchedTemplate(t)).toBe(true);
      const filled = t.replace("## Objetivo", "## Objetivo\nVender en línea.").replace("## Responsabilidad", "## Responsabilidad\nCobrar.");
      expect(planIsBlank(filled)).toBe(false);
      expect(isUntouchedTemplate(filled)).toBe(false);
    }
    expect(planIsBlank("")).toBe(true);
    expect(planIsBlank("## Operaciones\n- Cobrar un pedido")).toBe(false);
  });

  it("cambiar el nombre no cuenta como tocarla", () => {
    expect(isUntouchedTemplate(planTemplate("api", "otro"))).toBe(true);
  });

  it("los comentarios no son parte del plan", () => {
    expect(withoutComments("a <!-- b --> c\n<!-- sin cerrar")).toBe("a  c\n");
  });
});
