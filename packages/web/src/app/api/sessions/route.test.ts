import type { NextRequest } from "next/server";
import { beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("next-auth", () => ({
  getServerSession: vi.fn(),
}));

vi.mock("next-auth/jwt", () => ({
  getToken: vi.fn(),
}));

vi.mock("@/lib/auth", () => ({
  authOptions: {},
}));

vi.mock("@/lib/control-plane", () => ({
  controlPlaneFetch: vi.fn(),
}));

import { getServerSession } from "next-auth";
import { getToken } from "next-auth/jwt";
import { controlPlaneFetch } from "@/lib/control-plane";
import { clearCurrentUserIdCacheForTests } from "@/lib/current-user";
import { GET, POST } from "./route";

function request(path: string) {
  return {
    nextUrl: new URL(`http://localhost${path}`),
  } as NextRequest;
}

describe("sessions API route", () => {
  beforeEach(() => {
    vi.resetAllMocks();
    clearCurrentUserIdCacheForTests();
  });

  it("returns 401 when the user session is missing", async () => {
    vi.mocked(getServerSession).mockResolvedValue(null);

    const response = await GET(request("/api/sessions?limit=50"));

    expect(response.status).toBe(401);
    await expect(response.json()).resolves.toEqual({ error: "Unauthorized" });
    expect(controlPlaneFetch).not.toHaveBeenCalled();
  });

  it("requires an authenticated user for session creation", async () => {
    vi.mocked(getServerSession).mockResolvedValue(null);

    const response = await POST(
      new Request("http://localhost/api/sessions", {
        method: "POST",
        body: JSON.stringify({}),
      }) as never
    );

    expect(response.status).toBe(401);
    expect(controlPlaneFetch).not.toHaveBeenCalled();
  });

  it("forwards provider-explicit session creation to the control plane", async () => {
    vi.mocked(getServerSession).mockResolvedValue({
      user: {
        id: "user-1",
        login: "alice",
        name: "Alice",
        email: "alice@example.test",
        image: "https://example.test/avatar.png",
      },
    } as never);
    vi.mocked(getToken).mockResolvedValue({
      accessToken: "scm-token",
      refreshToken: "refresh-token",
      accessTokenExpiresAt: 123,
    } as never);
    vi.mocked(controlPlaneFetch).mockResolvedValue(
      Response.json({ sessionId: "session-1", status: "created" }, { status: 200 })
    );

    const response = await POST(
      new Request("http://localhost/api/sessions", {
        method: "POST",
        body: JSON.stringify({
          repoProvider: "gitlab",
          repoOwner: "platform",
          repoName: "service",
          model: "openai/gpt-5.4",
          reasoningEffort: "medium",
          branch: "trunk",
        }),
      }) as never
    );

    expect(response.status).toBe(200);
    expect(controlPlaneFetch).toHaveBeenCalledWith("/sessions", {
      method: "POST",
      body: expect.any(String),
    });
    const forwardedBody = JSON.parse(
      vi.mocked(controlPlaneFetch).mock.calls[0]?.[1]?.body as string
    );
    expect(forwardedBody).toMatchObject({
      repoProvider: "gitlab",
      repoOwner: "platform",
      repoName: "service",
      model: "openai/gpt-5.4",
      reasoningEffort: "medium",
      branch: "trunk",
      spawnSource: "user",
      scmToken: "scm-token",
      scmRefreshToken: "refresh-token",
      scmTokenExpiresAt: 123,
      scmUserId: "user-1",
      scmLogin: "alice",
      scmName: "Alice",
      scmEmail: "alice@example.test",
      scmAvatarUrl: "https://example.test/avatar.png",
      userId: "user-1",
    });
  });

  it("forwards allowed session query params", async () => {
    vi.mocked(getServerSession).mockResolvedValue({ user: { id: "12345" } } as never);
    vi.mocked(controlPlaneFetch).mockResolvedValue(
      Response.json({ sessions: [], hasMore: false }, { status: 200 })
    );

    const response = await GET(
      request(
        "/api/sessions?debug=true&limit=10&offset=20&excludeStatus=archived&createdBy=0123456789abcdef0123456789abcdef"
      )
    );

    expect(controlPlaneFetch).toHaveBeenCalledWith(
      "/sessions?limit=10&offset=20&excludeStatus=archived&createdBy=0123456789abcdef0123456789abcdef"
    );
    expect(response.status).toBe(200);
    await expect(response.json()).resolves.toEqual({ sessions: [], hasMore: false });
  });

  it("resolves createdBy=me before forwarding sessions to the control plane", async () => {
    vi.mocked(getServerSession).mockResolvedValue({
      user: {
        id: "12345",
        login: "ada",
        name: "Ada Lovelace",
        email: "ada@example.com",
        image: "https://avatars.githubusercontent.com/u/12345",
      },
    } as never);
    vi.mocked(controlPlaneFetch)
      .mockResolvedValueOnce(Response.json({ userId: "0123456789abcdef0123456789abcdef" }))
      .mockResolvedValueOnce(Response.json({ sessions: [], hasMore: false }, { status: 200 }));

    const response = await GET(
      request("/api/sessions?limit=50&offset=0&excludeStatus=archived&createdBy=me")
    );

    expect(controlPlaneFetch).toHaveBeenNthCalledWith(1, "/provider-identities/github/12345", {
      method: "PUT",
      body: JSON.stringify({
        providerLogin: "ada",
        providerEmail: "ada@example.com",
        displayName: "Ada Lovelace",
        avatarUrl: "https://avatars.githubusercontent.com/u/12345",
      }),
    });
    expect(controlPlaneFetch).toHaveBeenNthCalledWith(
      2,
      "/sessions?limit=50&offset=0&excludeStatus=archived&createdBy=0123456789abcdef0123456789abcdef"
    );
    expect(response.status).toBe(200);
  });

  it("returns 409 when createdBy=me cannot resolve a GitHub user ID", async () => {
    vi.mocked(getServerSession).mockResolvedValue({ user: { email: "ada@example.com" } } as never);

    const response = await GET(request("/api/sessions?createdBy=me"));

    expect(response.status).toBe(409);
    await expect(response.json()).resolves.toEqual({ error: "GitHub user ID is unavailable" });
    expect(controlPlaneFetch).not.toHaveBeenCalled();
  });

  it("resolves createdBy=me alongside explicit creator filters", async () => {
    vi.mocked(getServerSession).mockResolvedValue({
      user: {
        id: "12345",
        login: "ada",
        name: "Ada Lovelace",
        email: "ada@example.com",
        image: "https://avatars.githubusercontent.com/u/12345",
      },
    } as never);
    vi.mocked(controlPlaneFetch)
      .mockResolvedValueOnce(Response.json({ userId: "0123456789abcdef0123456789abcdef" }))
      .mockResolvedValueOnce(Response.json({ sessions: [], hasMore: false }, { status: 200 }));

    const response = await GET(
      request("/api/sessions?createdBy=ffffffffffffffffffffffffffffffff&createdBy=me&limit=25")
    );

    expect(controlPlaneFetch).toHaveBeenNthCalledWith(1, "/provider-identities/github/12345", {
      method: "PUT",
      body: JSON.stringify({
        providerLogin: "ada",
        providerEmail: "ada@example.com",
        displayName: "Ada Lovelace",
        avatarUrl: "https://avatars.githubusercontent.com/u/12345",
      }),
    });
    expect(controlPlaneFetch).toHaveBeenNthCalledWith(
      2,
      "/sessions?limit=25&createdBy=ffffffffffffffffffffffffffffffff&createdBy=0123456789abcdef0123456789abcdef"
    );
    expect(response.status).toBe(200);
  });

  it("reuses the resolved current user across createdBy=me pagination requests", async () => {
    vi.mocked(getServerSession).mockResolvedValue({
      user: {
        id: "12345",
        login: "ada",
        name: "Ada Lovelace",
        email: "ada@example.com",
        image: "https://avatars.githubusercontent.com/u/12345",
      },
    } as never);
    vi.mocked(controlPlaneFetch)
      .mockResolvedValueOnce(Response.json({ userId: "0123456789abcdef0123456789abcdef" }))
      .mockResolvedValueOnce(Response.json({ sessions: [], hasMore: true }, { status: 200 }))
      .mockResolvedValueOnce(Response.json({ sessions: [], hasMore: false }, { status: 200 }));

    await GET(request("/api/sessions?limit=50&offset=0&excludeStatus=archived&createdBy=me"));
    await GET(request("/api/sessions?limit=50&offset=50&excludeStatus=archived&createdBy=me"));

    expect(controlPlaneFetch).toHaveBeenCalledTimes(3);
    expect(controlPlaneFetch).toHaveBeenNthCalledWith(1, "/provider-identities/github/12345", {
      method: "PUT",
      body: JSON.stringify({
        providerLogin: "ada",
        providerEmail: "ada@example.com",
        displayName: "Ada Lovelace",
        avatarUrl: "https://avatars.githubusercontent.com/u/12345",
      }),
    });
    expect(controlPlaneFetch).toHaveBeenNthCalledWith(
      2,
      "/sessions?limit=50&offset=0&excludeStatus=archived&createdBy=0123456789abcdef0123456789abcdef"
    );
    expect(controlPlaneFetch).toHaveBeenNthCalledWith(
      3,
      "/sessions?limit=50&offset=50&excludeStatus=archived&createdBy=0123456789abcdef0123456789abcdef"
    );
  });
});
