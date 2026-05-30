import { afterEach, describe, expect, it, vi } from "vitest";
import { authenticateTeamsRequest } from "../src/auth";
import { buildActivityUrl, sendBotFrameworkReply } from "../src/bot-framework";
import app from "../src/index";
import type { BotFrameworkActivity, Env } from "../src/types";

function makeEnv(overrides: Partial<Env> = {}): Env {
  return {
    CONTROL_PLANE_URL: "https://control.test",
    TEAMS_LOCAL_TEST_SECRET: "local-secret",
    OI_TEAMS_ACTIVITY_SECRET: "control-secret",
    TEAMS_REPO_MAPPINGS_JSON: JSON.stringify({
      "team:team-1": "gitlab:platform/service",
      default: "github:acme/fallback",
    }),
    ...overrides,
  };
}

function makeCtx() {
  return {
    props: {},
    waitUntil: vi.fn(),
    passThroughOnException: vi.fn(),
  } as any;
}

function makeActivity(overrides: Partial<BotFrameworkActivity> = {}): BotFrameworkActivity {
  return {
    type: "message",
    id: "activity-1",
    channelId: "msteams",
    serviceUrl: "https://smba.trafficmanager.net/amer/",
    conversation: { id: "conversation-1" },
    from: { id: "user-1", name: "User One", aadObjectId: "aad-1" },
    text: "@Open-Inspect fix this",
    channelData: {
      team: { id: "team-1" },
      channel: { id: "channel-1" },
    },
    ...overrides,
  };
}

afterEach(() => {
  vi.restoreAllMocks();
});

describe("Teams bot worker", () => {
  it("reports health", async () => {
    const response = await app.fetch(new Request("http://localhost/health"), makeEnv(), makeCtx());
    expect(response.status).toBe(200);
    expect(await response.json()).toEqual({
      status: "healthy",
      service: "open-inspect-teams-bot",
    });
  });

  it("rejects local activity requests without the adapter secret", async () => {
    const response = await app.fetch(
      new Request("http://localhost/api/messages", {
        method: "POST",
        body: JSON.stringify(makeActivity()),
        headers: { "content-type": "application/json" },
      }),
      makeEnv(),
      makeCtx()
    );

    expect(response.status).toBe(401);
    expect(await response.json()).toEqual({ error: "invalid local Teams adapter secret" });
  });

  it("maps a team to a repo and forwards the activity to the control plane", async () => {
    const fetchMock = vi.spyOn(globalThis, "fetch").mockResolvedValue(
      new Response(
        JSON.stringify({
          sessionId: "session-1",
          integrationEventId: "event-1",
          duplicate: false,
        }),
        { status: 200, headers: { "content-type": "application/json" } }
      )
    );

    const response = await app.fetch(
      new Request("http://localhost/api/messages", {
        method: "POST",
        body: JSON.stringify(makeActivity()),
        headers: {
          "content-type": "application/json",
          authorization: "Bearer local-secret",
        },
      }),
      makeEnv(),
      makeCtx()
    );

    expect(response.status).toBe(200);
    expect(await response.json()).toEqual({
      ok: true,
      sessionId: "session-1",
      integrationEventId: "event-1",
      duplicate: false,
    });

    expect(fetchMock).toHaveBeenCalledOnce();
    const [url, init] = fetchMock.mock.calls[0];
    expect(url).toBe("https://control.test/integrations/teams/activities");
    const headers = init?.headers as Headers;
    expect(headers.get("content-type")).toBe("application/json");
    expect(headers.get("authorization")).toBe("Bearer control-secret");
    expect(JSON.parse(init?.body as string).channelData.openInspect.repo).toBe(
      "gitlab:platform/service"
    );
  });

  it("preserves an explicit repo on the incoming activity", async () => {
    const fetchMock = vi.spyOn(globalThis, "fetch").mockResolvedValue(
      new Response(JSON.stringify({ sessionId: "session-2", integrationEventId: "event-2" }), {
        status: 200,
        headers: { "content-type": "application/json" },
      })
    );

    await app.fetch(
      new Request("http://localhost/api/messages", {
        method: "POST",
        body: JSON.stringify(
          makeActivity({
            channelData: {
              team: { id: "team-1" },
              openInspect: { repo: "gitlab:override/repo" },
            },
          })
        ),
        headers: {
          "content-type": "application/json",
          "x-open-inspect-teams-adapter-secret": "local-secret",
        },
      }),
      makeEnv(),
      makeCtx()
    );

    const [, init] = fetchMock.mock.calls[0];
    expect(JSON.parse(init?.body as string).channelData.openInspect.repo).toBe(
      "gitlab:override/repo"
    );
  });

  it("ignores non-message activities before forwarding", async () => {
    const fetchMock = vi.spyOn(globalThis, "fetch");
    const response = await app.fetch(
      new Request("http://localhost/api/messages", {
        method: "POST",
        body: JSON.stringify(makeActivity({ type: "conversationUpdate" })),
        headers: {
          "content-type": "application/json",
          authorization: "Bearer local-secret",
        },
      }),
      makeEnv(),
      makeCtx()
    );

    expect(response.status).toBe(200);
    expect(await response.json()).toEqual({
      ok: true,
      ignored: true,
      reason: "unsupported_activity_type",
    });
    expect(fetchMock).not.toHaveBeenCalled();
  });

  it("accepts callback payloads locally and skips delivery without Microsoft credentials", async () => {
    const response = await app.fetch(
      new Request("http://localhost/callbacks/session-started", {
        method: "POST",
        body: JSON.stringify({
          sessionId: "session-1",
          integrationEventId: "event-1",
          text: "Started session session-1",
          serviceUrl: "https://smba.trafficmanager.net/amer/",
          conversation: { id: "conversation-1" },
        }),
        headers: {
          "content-type": "application/json",
          authorization: "Bearer control-secret",
        },
      }),
      makeEnv(),
      makeCtx()
    );

    expect(response.status).toBe(202);
    expect(await response.json()).toEqual({
      ok: true,
      sent: false,
      reason: "botFrameworkCredentialsMissing",
    });
  });
});

describe("Bot Framework helpers", () => {
  it("builds activity reply and conversation URLs", () => {
    expect(buildActivityUrl("https://service.test/", "conversation/1", "reply/1")).toBe(
      "https://service.test/v3/conversations/conversation%2F1/activities/reply%2F1"
    );
    expect(buildActivityUrl("https://service.test/", "conversation/1", undefined)).toBe(
      "https://service.test/v3/conversations/conversation%2F1/activities"
    );
  });

  it("requests a Bot Framework token and posts a reply", async () => {
    const fetchMock = vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const url = typeof input === "string" ? input : input.toString();
      if (url === "https://login.test/token") {
        return new Response(JSON.stringify({ access_token: "access-token" }), {
          status: 200,
          headers: { "content-type": "application/json" },
        });
      }
      if (url === "https://service.test/v3/conversations/conversation-1/activities/reply-1") {
        return new Response(JSON.stringify({ id: "reply-id" }), {
          status: 201,
          headers: { "content-type": "application/json" },
        });
      }
      return new Response("not found", { status: 404 });
    });

    const result = await sendBotFrameworkReply(
      makeEnv({
        MICROSOFT_APP_ID: "app-id",
        MICROSOFT_APP_PASSWORD: "app-password",
        MICROSOFT_TOKEN_URL: "https://login.test/token",
      }),
      {
        text: "Session started",
        serviceUrl: "https://service.test",
        conversation: { id: "conversation-1" },
        replyToId: "reply-1",
      }
    );

    expect(result).toEqual({ sent: true, httpStatus: 201 });
    expect(fetchMock).toHaveBeenCalledTimes(2);
    const [, replyInit] = fetchMock.mock.calls[1];
    expect(replyInit?.headers).toEqual({
      authorization: "Bearer access-token",
      "content-type": "application/json",
    });
    expect(JSON.parse(replyInit?.body as string)).toEqual({
      type: "message",
      text: "Session started",
    });
  });
});

describe("Bot Framework JWT authentication", () => {
  it("validates a locally signed Bot Framework-style JWT with fake JWKS", async () => {
    const { token, jwk } = await createJwtFixture({
      aud: "app-id",
      iss: "https://api.botframework.com",
      serviceUrl: "https://smba.trafficmanager.net/amer/",
    });

    vi.spyOn(globalThis, "fetch").mockResolvedValue(
      new Response(JSON.stringify({ keys: [jwk] }), {
        status: 200,
        headers: { "content-type": "application/json" },
      })
    );

    const result = await authenticateTeamsRequest(
      new Request("http://localhost/api/messages", {
        headers: { authorization: `Bearer ${token}` },
      }),
      makeEnv({
        TEAMS_LOCAL_TEST_SECRET: undefined,
        MICROSOFT_APP_ID: "app-id",
        BOT_FRAMEWORK_JWKS_URL: "https://jwks.test/keys-mismatch",
      }),
      makeActivity()
    );

    expect(result).toEqual({ ok: true, mode: "bot-framework" });
  });

  it("rejects a valid JWT when the serviceUrl claim does not match the activity", async () => {
    const { token, jwk } = await createJwtFixture({
      aud: "app-id",
      iss: "https://api.botframework.com",
      serviceUrl: "https://smba.trafficmanager.net/emea/",
    });

    vi.spyOn(globalThis, "fetch").mockResolvedValue(
      new Response(JSON.stringify({ keys: [jwk] }), {
        status: 200,
        headers: { "content-type": "application/json" },
      })
    );

    const result = await authenticateTeamsRequest(
      new Request("http://localhost/api/messages", {
        headers: { authorization: `Bearer ${token}` },
      }),
      makeEnv({
        TEAMS_LOCAL_TEST_SECRET: undefined,
        MICROSOFT_APP_ID: "app-id",
        BOT_FRAMEWORK_JWKS_URL: "https://jwks.test/keys",
      }),
      makeActivity()
    );

    expect(result).toEqual({
      ok: false,
      status: 401,
      error: "Bot Framework serviceUrl claim does not match activity",
    });
  });
});

async function createJwtFixture(claims: Record<string, unknown>) {
  const keyPair = (await crypto.subtle.generateKey(
    {
      name: "RSASSA-PKCS1-v1_5",
      modulusLength: 2048,
      publicExponent: new Uint8Array([1, 0, 1]),
      hash: "SHA-256",
    },
    true,
    ["sign", "verify"]
  )) as CryptoKeyPair;
  const jwk = (await crypto.subtle.exportKey("jwk", keyPair.publicKey)) as JsonWebKey & {
    kid?: string;
    alg?: string;
    use?: string;
  };
  jwk.kid = "test-key";
  jwk.alg = "RS256";
  jwk.use = "sig";

  const nowSeconds = Math.floor(Date.now() / 1000);
  const header = base64UrlJson({ alg: "RS256", kid: "test-key", typ: "JWT" });
  const payload = base64UrlJson({
    exp: nowSeconds + 300,
    nbf: nowSeconds - 30,
    ...claims,
  });
  const signature = await crypto.subtle.sign(
    "RSASSA-PKCS1-v1_5",
    keyPair.privateKey,
    new TextEncoder().encode(`${header}.${payload}`)
  );

  return {
    token: `${header}.${payload}.${base64Url(new Uint8Array(signature))}`,
    jwk,
  };
}

function base64UrlJson(value: unknown): string {
  return base64Url(new TextEncoder().encode(JSON.stringify(value)));
}

function base64Url(bytes: Uint8Array): string {
  let binary = "";
  for (const byte of bytes) {
    binary += String.fromCharCode(byte);
  }
  return btoa(binary).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/g, "");
}
