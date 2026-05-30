import { afterEach, describe, expect, it, vi } from "vitest";
import { getVerifiedPrimaryGitHubEmail } from "./auth";
import {
  buildLocalUserIdentity,
  localUserEmailFromUsername,
  localUserIdFromUsername,
  normalizeLocalUsername,
} from "./local-users";

describe("getVerifiedPrimaryGitHubEmail", () => {
  afterEach(() => {
    vi.restoreAllMocks();
    vi.unstubAllEnvs();
  });

  it("returns the verified primary GitHub email", async () => {
    vi.spyOn(globalThis, "fetch").mockResolvedValue(
      new Response(
        JSON.stringify([
          { email: "other@example.com", primary: false, verified: true, visibility: "private" },
          { email: "user@company.com", primary: true, verified: true, visibility: "private" },
        ])
      )
    );

    await expect(getVerifiedPrimaryGitHubEmail("token")).resolves.toBe("user@company.com");
  });

  it("rejects an unverified primary GitHub email", async () => {
    vi.spyOn(globalThis, "fetch").mockResolvedValue(
      new Response(
        JSON.stringify([
          { email: "user@company.com", primary: true, verified: false, visibility: "private" },
        ])
      )
    );

    await expect(getVerifiedPrimaryGitHubEmail("token")).resolves.toBeNull();
  });

  it("returns null when GitHub email lookup fails", async () => {
    vi.spyOn(globalThis, "fetch").mockResolvedValue(new Response(null, { status: 403 }));

    await expect(getVerifiedPrimaryGitHubEmail("token")).resolves.toBeNull();
  });

  it("uses the local credentials provider in self-hosted auth mode", async () => {
    vi.stubEnv("OI_WEB_AUTH_MODE", "local");
    vi.resetModules();

    const { authOptions } = await import("./auth");

    expect(authOptions.providers.map((provider) => provider.id)).toEqual(["credentials"]);
  });

  it("uses the local credentials provider in local-users auth mode", async () => {
    vi.stubEnv("OI_WEB_AUTH_MODE", "local-users");
    vi.resetModules();

    const { authOptions } = await import("./auth");

    expect(authOptions.providers.map((provider) => provider.id)).toEqual(["credentials"]);
  });
});

describe("local user identity", () => {
  it("normalizes usernames into stable local user IDs", () => {
    expect(normalizeLocalUsername(" Alice Smith ")).toBe("alice-smith");
    expect(localUserIdFromUsername(" Alice Smith ")).toBe("local:alice-smith");
  });

  it("builds a local user identity with a deterministic fallback email", () => {
    expect(buildLocalUserIdentity({ username: "Bob" })).toEqual({
      id: "local:bob",
      login: "bob",
      name: "Bob",
      email: "bob@local.open-inspect.test",
    });
    expect(localUserEmailFromUsername("Bob")).toBe("bob@local.open-inspect.test");
  });

  it("rejects empty local usernames", () => {
    expect(() => buildLocalUserIdentity({ username: " !!! " })).toThrow(
      "Local username is required"
    );
  });
});
