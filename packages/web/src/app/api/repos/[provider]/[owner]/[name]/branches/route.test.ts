import { beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("next-auth", () => ({
  getServerSession: vi.fn(),
}));

vi.mock("@/lib/auth", () => ({
  authOptions: {},
}));

vi.mock("@/lib/control-plane", () => ({
  controlPlaneFetch: vi.fn(),
}));

import { getServerSession } from "next-auth";
import { controlPlaneFetch } from "@/lib/control-plane";
import { GET } from "./route";

describe("provider-explicit repo branches API route", () => {
  beforeEach(() => {
    vi.resetAllMocks();
  });

  it("requires an authenticated user", async () => {
    vi.mocked(getServerSession).mockResolvedValue(null);

    const response = await GET(
      new Request("http://localhost/api/repos/gitlab/acme/app/branches") as never,
      {
        params: Promise.resolve({ provider: "gitlab", owner: "acme", name: "app" }),
      }
    );

    expect(response.status).toBe(401);
    expect(controlPlaneFetch).not.toHaveBeenCalled();
  });

  it("proxies provider, owner, and repo name to the control plane path", async () => {
    vi.mocked(getServerSession).mockResolvedValue({ user: { id: "user-1" } } as never);
    vi.mocked(controlPlaneFetch).mockResolvedValue(
      Response.json({ branches: [{ name: "trunk" }] }, { status: 200 })
    );

    const response = await GET(
      new Request("http://localhost/api/repos/gitlab/acme/app/branches") as never,
      {
        params: Promise.resolve({ provider: "gitlab", owner: "acme", name: "app" }),
      }
    );

    expect(controlPlaneFetch).toHaveBeenCalledWith("/repos/gitlab/acme/app/branches");
    expect(response.status).toBe(200);
    await expect(response.json()).resolves.toEqual({ branches: [{ name: "trunk" }] });
  });
});
