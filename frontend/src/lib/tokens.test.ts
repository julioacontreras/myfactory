import { describe, expect, it } from "vitest";

import { formatTokens, formatTokenUse, stepTokens } from "./format";

describe("tokens", () => {
  it("acorta las cantidades", () => {
    expect(formatTokens(850)).toBe("850");
    expect(formatTokens(4_560)).toBe("4,6 k");
    expect(formatTokens(35_400)).toBe("35 k");
    expect(formatTokens(1_250_000)).toBe("1,3 M");
    expect(formatTokens(12_000_000)).toBe("12 M");
  });

  it("muestra el total y los escritos, y nada si no hubo llamadas", () => {
    expect(formatTokenUse({ tokens_read: 120_000, tokens_written: 3_000 })).toBe("123 k tokens (3 k escritos)");
    expect(formatTokenUse({ tokens_read: 0, tokens_written: 0 })).toBe("");
  });

  it("los leídos de un paso incluyen la caché", () => {
    expect(
      stepTokens({ input_tokens: 10, cache_read_tokens: 100_000, cache_write_tokens: 2_000, output_tokens: 500 }),
    ).toEqual({ tokens_read: 102_010, tokens_written: 500 });
  });
});
