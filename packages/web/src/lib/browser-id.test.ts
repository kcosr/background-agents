import { describe, expect, it, vi } from "vitest";
import { createBrowserId } from "./browser-id";

describe("createBrowserId", () => {
  it("uses crypto.randomUUID when available", () => {
    expect(createBrowserId({ randomUUID: () => "uuid-1" })).toBe("uuid-1");
  });

  it("falls back to crypto.getRandomValues when randomUUID is unavailable", () => {
    const getRandomValues = vi.fn((array: Uint8Array) => {
      array.set([0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15]);
      return array;
    });

    expect(createBrowserId({ getRandomValues })).toBe("00010203-0405-4607-8809-0a0b0c0d0e0f");
    expect(getRandomValues).toHaveBeenCalledOnce();
  });
});
