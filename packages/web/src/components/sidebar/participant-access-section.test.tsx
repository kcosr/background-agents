// @vitest-environment jsdom
/// <reference types="@testing-library/jest-dom" />

import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import * as matchers from "@testing-library/jest-dom/matchers";
import { SWRConfig } from "swr";

expect.extend(matchers);

vi.mock("next-auth/react", () => ({
  useSession: () => ({
    data: {
      user: {
        id: "local:alice",
      },
    },
  }),
}));

function ownerParticipant() {
  return {
    id: "participant-owner",
    userId: "local:alice",
    scmUserId: "local:alice",
    scmLogin: "alice",
    scmName: "Alice",
    scmEmail: "alice@local.open-inspect.test",
    avatarUrl: null,
    role: "owner",
    joinedAt: 1,
  };
}

describe("ParticipantAccessSection", () => {
  beforeEach(() => {
    vi.stubEnv("NEXT_PUBLIC_OI_WEB_AUTH_MODE", "local-users");
    vi.resetModules();
  });

  afterEach(() => {
    cleanup();
    vi.restoreAllMocks();
    vi.unstubAllEnvs();
  });

  it("lets the owner add a local viewer participant", async () => {
    const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input);
      if (url !== "/api/sessions/session-1/participants") {
        throw new Error(`Unexpected fetch for ${url}`);
      }

      if (init?.method === "POST") {
        return Response.json({
          participant: {
            ...ownerParticipant(),
            id: "participant-bob",
            userId: "local:bob",
            scmUserId: "local:bob",
            scmLogin: "bob",
            scmName: "Bob",
            scmEmail: "bob@local.open-inspect.test",
            role: "viewer",
          },
        });
      }

      return Response.json({ participants: [ownerParticipant()] });
    });
    vi.stubGlobal("fetch", fetchMock);

    const { ParticipantAccessSection } = await import("./participant-access-section");

    render(
      <SWRConfig
        value={{ provider: () => new Map(), dedupingInterval: 0, revalidateOnFocus: false }}
      >
        <ParticipantAccessSection sessionId="session-1" />
      </SWRConfig>
    );

    expect(await screen.findByText("Alice")).toBeInTheDocument();

    fireEvent.change(screen.getByPlaceholderText("Username"), { target: { value: "Bob" } });
    fireEvent.change(screen.getByPlaceholderText("Display name"), { target: { value: "Bob" } });
    fireEvent.change(screen.getByDisplayValue("Member"), { target: { value: "viewer" } });
    fireEvent.click(screen.getByRole("button", { name: /add/i }));

    await waitFor(() => {
      expect(fetchMock).toHaveBeenCalledWith(
        "/api/sessions/session-1/participants",
        expect.objectContaining({ method: "POST" })
      );
    });

    const postCall = fetchMock.mock.calls.find(([, init]) => init?.method === "POST");
    expect(JSON.parse(postCall?.[1]?.body as string)).toMatchObject({
      userId: "local:bob",
      scmUserId: "local:bob",
      scmLogin: "bob",
      scmName: "Bob",
      scmEmail: "bob@local.open-inspect.test",
      role: "viewer",
    });
  });
});
