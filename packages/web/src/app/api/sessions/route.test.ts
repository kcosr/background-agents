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
import { POST } from "./route";

describe("sessions API route", () => {
  beforeEach(() => {
    vi.resetAllMocks();
  });

  it("requires an authenticated user", async () => {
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
        login: "kevin",
        name: "Kevin",
        email: "kevin@example.test",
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
      scmLogin: "kevin",
      scmName: "Kevin",
      scmEmail: "kevin@example.test",
      scmAvatarUrl: "https://example.test/avatar.png",
      userId: "user-1",
    });
  });
});
