import type { Env, TeamsCallbackPayload } from "./types";

const DEFAULT_TOKEN_URL = "https://login.microsoftonline.com/botframework.com/oauth2/v2.0/token";
const BOT_FRAMEWORK_SCOPE = "https://api.botframework.com/.default";

export async function sendBotFrameworkReply(
  env: Env,
  payload: TeamsCallbackPayload
): Promise<{ sent: boolean; reason?: string; httpStatus?: number }> {
  if (!env.MICROSOFT_APP_ID || !env.MICROSOFT_APP_PASSWORD) {
    return { sent: false, reason: "botFrameworkCredentialsMissing" };
  }
  if (!payload.serviceUrl || !payload.conversation?.id || !payload.text) {
    return { sent: false, reason: "callbackPayloadIncomplete" };
  }

  const accessToken = await acquireBotFrameworkToken(env);
  const url = buildActivityUrl(payload.serviceUrl, payload.conversation.id, payload.replyToId);
  const response = await fetch(url, {
    method: "POST",
    headers: {
      authorization: `Bearer ${accessToken}`,
      "content-type": "application/json",
    },
    body: JSON.stringify({
      type: "message",
      text: payload.text,
    }),
  });
  return { sent: response.ok, httpStatus: response.status };
}

export function buildActivityUrl(
  serviceUrl: string,
  conversationId: string,
  replyToId: string | undefined
): string {
  const base = serviceUrl.replace(/\/+$/, "");
  const conversation = encodeURIComponent(conversationId);
  if (replyToId?.trim()) {
    return `${base}/v3/conversations/${conversation}/activities/${encodeURIComponent(replyToId)}`;
  }
  return `${base}/v3/conversations/${conversation}/activities`;
}

async function acquireBotFrameworkToken(env: Env): Promise<string> {
  const body = new URLSearchParams({
    grant_type: "client_credentials",
    client_id: env.MICROSOFT_APP_ID ?? "",
    client_secret: env.MICROSOFT_APP_PASSWORD ?? "",
    scope: BOT_FRAMEWORK_SCOPE,
  });
  const response = await fetch(env.MICROSOFT_TOKEN_URL || DEFAULT_TOKEN_URL, {
    method: "POST",
    headers: {
      "content-type": "application/x-www-form-urlencoded",
    },
    body,
  });
  if (!response.ok) {
    throw new Error(`Bot Framework token request returned ${response.status}`);
  }
  const payload = (await response.json()) as { access_token?: string };
  if (!payload.access_token) {
    throw new Error("Bot Framework token response did not include access_token");
  }
  return payload.access_token;
}
