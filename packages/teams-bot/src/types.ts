export interface Env {
  CONTROL_PLANE_URL: string;
  OI_TEAMS_ACTIVITY_SECRET?: string;
  TEAMS_LOCAL_TEST_SECRET?: string;
  TEAMS_DEFAULT_REPO?: string;
  TEAMS_REPO_MAPPINGS_JSON?: string;
  MICROSOFT_APP_ID?: string;
  MICROSOFT_APP_PASSWORD?: string;
  MICROSOFT_TOKEN_URL?: string;
  BOT_FRAMEWORK_OPENID_CONFIG_URL?: string;
  BOT_FRAMEWORK_JWKS_URL?: string;
  LOG_LEVEL?: string;
}

export interface BotFrameworkActivity {
  type?: string;
  id?: string;
  channelId?: string;
  serviceUrl?: string;
  conversation?: {
    id?: string;
    [key: string]: unknown;
  };
  from?: {
    id?: string;
    name?: string;
    aadObjectId?: string;
    userPrincipalName?: string;
    [key: string]: unknown;
  };
  text?: string;
  replyToId?: string;
  channelData?: {
    team?: { id?: string; [key: string]: unknown };
    channel?: { id?: string; [key: string]: unknown };
    openInspect?: { repo?: string; [key: string]: unknown };
    [key: string]: unknown;
  };
  [key: string]: unknown;
}

export interface TeamsCallbackPayload {
  type?: string;
  text?: string;
  integrationEventId?: string;
  sessionId?: string;
  conversation?: {
    id?: string;
    [key: string]: unknown;
  };
  replyToId?: string;
  serviceUrl?: string;
}

export interface ControlPlaneSessionResponse {
  integrationEventId?: string;
  sessionId?: string;
  status?: string;
  duplicate?: boolean;
  callback?: unknown;
}
