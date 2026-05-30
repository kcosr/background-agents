import type { Env } from "./types";

const BOT_FRAMEWORK_OPENID_CONFIG_URL =
  "https://login.botframework.com/v1/.well-known/openidconfiguration";
const BOT_FRAMEWORK_ISSUER = "https://api.botframework.com";
const CLOCK_SKEW_SECONDS = 300;
const JWKS_CACHE_TTL_MS = 5 * 60 * 1000;

let cachedJwks:
  | {
      url: string;
      expiresAt: number;
      keys: BotFrameworkJwk[];
    }
  | undefined;

interface BotFrameworkJwk extends JsonWebKey {
  kid?: string;
}

export type AuthResult =
  | { ok: true; mode: "local" | "bot-framework" }
  | { ok: false; status: number; error: string };

interface BotFrameworkClaims {
  aud?: string | string[];
  iss?: string;
  exp?: number;
  nbf?: number;
  serviceUrl?: string;
  serviceurl?: string;
  [key: string]: unknown;
}

export async function authenticateTeamsRequest(
  request: Request,
  env: Env,
  activity: { serviceUrl?: string; channelId?: string | undefined }
): Promise<AuthResult> {
  if (env.TEAMS_LOCAL_TEST_SECRET) {
    return authenticateLocalRequest(request, env.TEAMS_LOCAL_TEST_SECRET);
  }

  const authorization = request.headers.get("authorization");
  if (!authorization?.startsWith("Bearer ")) {
    return { ok: false, status: 401, error: "missing Bot Framework bearer token" };
  }

  if (!env.MICROSOFT_APP_ID) {
    return { ok: false, status: 503, error: "MICROSOFT_APP_ID is required" };
  }

  return authenticateBotFrameworkRequest(authorization, env, activity);
}

function authenticateLocalRequest(request: Request, expected: string): AuthResult {
  const bearer = request.headers.get("authorization")?.replace(/^Bearer\s+/i, "");
  const header = request.headers.get("x-open-inspect-teams-adapter-secret");
  if (bearer === expected || header === expected) {
    return { ok: true, mode: "local" };
  }
  return { ok: false, status: 401, error: "invalid local Teams adapter secret" };
}

async function authenticateBotFrameworkRequest(
  authorization: string,
  env: Env,
  activity: { serviceUrl?: string; channelId?: string | undefined }
): Promise<AuthResult> {
  if (activity.channelId && activity.channelId !== "msteams") {
    return { ok: false, status: 401, error: "activity channelId is not msteams" };
  }

  try {
    const token = authorization.replace(/^Bearer\s+/i, "");
    const claims = await verifyBotFrameworkJwt(token, env);
    const claimsError = validateBotFrameworkClaims(claims, env, activity.serviceUrl);
    if (claimsError) return { ok: false, status: 401, error: claimsError };
    return { ok: true, mode: "bot-framework" };
  } catch (error) {
    return {
      ok: false,
      status: 401,
      error: error instanceof Error ? error.message : String(error),
    };
  }
}

export function verifyCallbackSecret(request: Request, env: Env): AuthResult {
  const expected = env.OI_TEAMS_ACTIVITY_SECRET;
  if (!expected) return { ok: true, mode: "local" };
  const bearer = request.headers.get("authorization")?.replace(/^Bearer\s+/i, "");
  const header = request.headers.get("x-open-inspect-teams-secret");
  if (bearer === expected || header === expected) {
    return { ok: true, mode: "local" };
  }
  return { ok: false, status: 401, error: "invalid callback secret" };
}

async function verifyBotFrameworkJwt(token: string, env: Env): Promise<BotFrameworkClaims> {
  const parts = token.split(".");
  if (parts.length !== 3) throw new Error("invalid Bot Framework JWT");

  const header = decodeJwtPart(parts[0]) as { alg?: string; kid?: string };
  if (header.alg !== "RS256") throw new Error("Bot Framework JWT alg must be RS256");
  if (!header.kid) throw new Error("Bot Framework JWT is missing kid");

  const jwk = (await getBotFrameworkJwks(env)).find((key) => key.kid === header.kid);
  if (!jwk) throw new Error("Bot Framework signing key not found");

  const key = await crypto.subtle.importKey(
    "jwk",
    jwk,
    { name: "RSASSA-PKCS1-v1_5", hash: "SHA-256" },
    false,
    ["verify"]
  );
  const verified = await crypto.subtle.verify(
    "RSASSA-PKCS1-v1_5",
    key,
    decodeBase64Url(parts[2]),
    new TextEncoder().encode(`${parts[0]}.${parts[1]}`)
  );
  if (!verified) throw new Error("invalid Bot Framework JWT signature");

  return decodeJwtPart(parts[1]) as BotFrameworkClaims;
}

function validateBotFrameworkClaims(
  claims: BotFrameworkClaims,
  env: Env,
  serviceUrl: string | undefined
): string | null {
  const nowSeconds = Math.floor(Date.now() / 1000);
  if (claims.iss !== BOT_FRAMEWORK_ISSUER) return "invalid Bot Framework issuer";
  if (!claimAudienceMatches(claims.aud, env.MICROSOFT_APP_ID ?? "")) {
    return "invalid Bot Framework audience";
  }
  if (typeof claims.exp !== "number" || claims.exp + CLOCK_SKEW_SECONDS < nowSeconds) {
    return "expired Bot Framework JWT";
  }
  if (typeof claims.nbf === "number" && claims.nbf - CLOCK_SKEW_SECONDS > nowSeconds) {
    return "Bot Framework JWT is not valid yet";
  }

  const claimServiceUrl = claims.serviceUrl ?? claims.serviceurl;
  if (serviceUrl && claimServiceUrl !== serviceUrl) {
    return "Bot Framework serviceUrl claim does not match activity";
  }
  return null;
}

async function getBotFrameworkJwks(env: Env): Promise<BotFrameworkJwk[]> {
  const jwksUrl = await resolveJwksUrl(env);
  const now = Date.now();
  if (cachedJwks && cachedJwks.url === jwksUrl && cachedJwks.expiresAt > now) {
    return cachedJwks.keys;
  }

  const response = await fetch(jwksUrl);
  if (!response.ok) throw new Error(`Bot Framework JWKS request returned ${response.status}`);
  const payload = (await response.json()) as { keys?: BotFrameworkJwk[] };
  if (!Array.isArray(payload.keys)) throw new Error("Bot Framework JWKS response is invalid");

  cachedJwks = {
    url: jwksUrl,
    expiresAt: now + JWKS_CACHE_TTL_MS,
    keys: payload.keys,
  };
  return payload.keys;
}

async function resolveJwksUrl(env: Env): Promise<string> {
  if (env.BOT_FRAMEWORK_JWKS_URL) return env.BOT_FRAMEWORK_JWKS_URL;

  const response = await fetch(
    env.BOT_FRAMEWORK_OPENID_CONFIG_URL || BOT_FRAMEWORK_OPENID_CONFIG_URL
  );
  if (!response.ok) {
    throw new Error(`Bot Framework OpenID metadata request returned ${response.status}`);
  }
  const payload = (await response.json()) as { jwks_uri?: string };
  if (!payload.jwks_uri) throw new Error("Bot Framework OpenID metadata missing jwks_uri");
  return payload.jwks_uri;
}

function claimAudienceMatches(audience: string | string[] | undefined, expected: string): boolean {
  if (!expected) return false;
  if (Array.isArray(audience)) return audience.includes(expected);
  return audience === expected;
}

function decodeJwtPart(value: string): unknown {
  return JSON.parse(new TextDecoder().decode(decodeBase64Url(value)));
}

function decodeBase64Url(value: string): Uint8Array {
  const normalized = value.replace(/-/g, "+").replace(/_/g, "/");
  const padded = normalized.padEnd(normalized.length + ((4 - (normalized.length % 4)) % 4), "=");
  const binary = atob(padded);
  const bytes = new Uint8Array(binary.length);
  for (let index = 0; index < binary.length; index += 1) {
    bytes[index] = binary.charCodeAt(index);
  }
  return bytes;
}
