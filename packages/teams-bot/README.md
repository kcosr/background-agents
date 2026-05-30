# Open-Inspect Teams Bot Adapter

`@open-inspect/teams-bot` is a Cloudflare Worker/Hono adapter for Microsoft Teams. It owns the
Microsoft Bot Framework edge concerns and forwards normalized Teams activities to the self-hosted
Open-Inspect control plane.

## Runtime Flow

```text
Microsoft Teams
  -> Bot Framework messaging endpoint
  -> packages/teams-bot /api/messages
  -> self-hosted-control /integrations/teams/activities
  -> durable integration event
  -> local session creation
```

The self-hosted control plane remains provider-neutral. This adapter handles:

- Bot Framework JWT validation for production traffic
- local shared-secret auth for credential-free smoke tests
- repository routing from `channelData.openInspect.repo` or configured team/channel mappings
- forwarding accepted message activities to the control plane
- callback replies through the Bot Framework Connector when Microsoft credentials are configured

## Configuration

Required:

```bash
CONTROL_PLANE_URL=https://open-inspect-control.internal
OI_TEAMS_ACTIVITY_SECRET=shared-secret-between-adapter-and-control-plane
MICROSOFT_APP_ID=00000000-0000-0000-0000-000000000000
MICROSOFT_APP_PASSWORD=bot-framework-client-secret
```

Repository routing:

```bash
TEAMS_DEFAULT_REPO=gitlab:platform/service
TEAMS_REPO_MAPPINGS_JSON='{
  "team:team-id": "gitlab:platform/service",
  "channel:channel-id": "github:acme/app",
  "conversation:conversation-id": "gitlab:platform/incident-bot",
  "default": "gitlab:platform/service"
}'
```

Local-only smoke testing:

```bash
TEAMS_LOCAL_TEST_SECRET=local-adapter-secret
```

When `TEAMS_LOCAL_TEST_SECRET` is set, `/api/messages` accepts either
`Authorization: Bearer $TEAMS_LOCAL_TEST_SECRET` or
`X-Open-Inspect-Teams-Adapter-Secret: $TEAMS_LOCAL_TEST_SECRET` instead of validating Microsoft
JWTs. Do not enable this for internet-facing production traffic.

Test-only metadata override knobs:

```bash
BOT_FRAMEWORK_OPENID_CONFIG_URL=https://metadata.test/.well-known/openidconfiguration
BOT_FRAMEWORK_JWKS_URL=https://metadata.test/keys
```

Production should normally use the Microsoft defaults.

## Routes

- `GET /health`
- `POST /api/messages`
- `POST /callbacks/session-started`

Register `/api/messages` as the Teams bot messaging endpoint. Configure the self-hosted control
plane with:

```bash
OI_TEAMS_CALLBACK_URL=https://teams-adapter.example.internal/callbacks/session-started
```

The callback route validates `OI_TEAMS_ACTIVITY_SECRET` and sends a Bot Framework reply when
`MICROSOFT_APP_ID` and `MICROSOFT_APP_PASSWORD` are configured. Without Microsoft credentials it
returns `202` and records that delivery was skipped, which keeps local tests credential-free.

## Local Verification

```bash
npm test -w @open-inspect/teams-bot
npm run typecheck -w @open-inspect/teams-bot
npm run build -w @open-inspect/teams-bot
```

The tests mock Bot Framework metadata, JWKS, token, connector, and control-plane calls. They do not
call Microsoft or other third-party backends.

## Microsoft References

- Teams bot concepts: https://learn.microsoft.com/en-us/microsoftteams/platform/bots/bot-concepts
- Teams conversation messages:
  https://learn.microsoft.com/en-us/microsoftteams/platform/bots/how-to/conversations/conversation-messages
- Teams proactive messages:
  https://learn.microsoft.com/en-us/microsoftteams/platform/bots/how-to/conversations/send-proactive-messages
- Bot Framework Connector authentication:
  https://learn.microsoft.com/en-us/azure/bot-service/rest-api/bot-framework-rest-connector-authentication
