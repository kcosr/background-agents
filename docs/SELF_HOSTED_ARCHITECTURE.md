# Self-Hosted Architecture

Open-Inspect can be split into two deployable shapes:

- **Cloud shape**: the existing Cloudflare Workers, Durable Objects, D1, R2, Modal, Daytona, and bot
  workers.
- **Self-hosted shape**: a local control-plane daemon, SQLite, local object storage, and local
  `aw-gateway` sandboxes.

This document defines the self-hosted shape. It is intentionally a sibling implementation, not a
compatibility layer inside the Cloudflare Durable Object code.

## Target System

```text
Next.js web
  -> self-hosted-control HTTP API
  -> SQLite durable state
  -> session actors in the daemon
  -> aw-gateway sandbox provider
  -> Podman/Docker container
  -> sandbox_runtime.entrypoint
  -> OpenCode
```

The durable boundary is SQLite. In-memory state is only a live coordination cache for WebSockets,
prompt dispatch, timers, and active sandbox connections.

## Decisions

### Control Plane

The self-hosted control plane is a new Rust service in `packages/self-hosted-control`.

Reasoning:

- Durable Objects are a Cloudflare-specific actor runtime.
- A local daemon needs process lifecycle, local networking, SQLite ownership, and explicit
  shutdown/recovery behavior.
- Keeping the implementations separate avoids conditional code that makes both deployment modes
  harder to reason about.

### Storage

SQLite is authoritative for:

- schema migrations
- sessions
- participants
- websocket token hashes
- messages
- sandbox event log
- artifacts
- sandbox state
- provider operation audit records
- encrypted global secrets
- encrypted repo-scoped secrets
- model preferences

Media bytes are stored on the local filesystem under `OI_SELF_HOSTED_MEDIA_ROOT`, which defaults to
`.open-inspect/media`. SQLite stores the artifact row, object key, MIME type, size, and metadata;
the filesystem stores the screenshot/video payload.

The daemon can restart at any point and recover session state from SQLite. Active WebSocket
connections and in-flight prompt dispatch are recreated from persisted state.

### Session Runtime

Each active session is represented by a restartable in-process actor.

The actor owns:

- browser WebSocket subscribers
- one sandbox WebSocket
- active participant presence
- prompt queue dispatch
- processing status
- event broadcasts
- sandbox lifecycle transitions

The actor does not own canonical data. It writes state changes to SQLite before broadcasting them.
Live presence is intentionally process-local: durable participant rows are stored in SQLite for
identity and attribution, while current active/idle/left state is rebuilt as browsers reconnect.
Typing messages mirror the cloud control plane behavior by warming/spawning a sandbox when no
sandbox is connected yet.

Participant rows now carry a durable role:

- `owner`: created with the session; can add participants, rename, archive, and unarchive
- `member`: can connect, read, prompt, stop, and update their presence
- `viewer`: can connect, read event history, and update presence, but cannot prompt, stop, warm the
  sandbox, or mutate session state

WebSocket token creation requires an existing participant row. Additional users are admitted through
the participant API instead of implicitly joining every session they can name.

### Sandbox Provider

The self-hosted provider boundary is:

```text
Session actor -> SandboxProvider trait -> aw-gateway adapter -> local container
```

The `aw-gateway` provider is responsible for starting a container with the existing sandbox runtime
contract:

- `SANDBOX_ID`
- `SANDBOX_AUTH_TOKEN`
- `CONTROL_PLANE_URL`
- `SESSION_CONFIG`
- user-provided environment variables

The first provider implementation uses the existing `aw-gateway` HTTP API:

```http
POST /api/v1/run
```

with a detached command shaped as:

```json
{
  "target": "open-inspect",
  "session_id": "local-sandbox-id",
  "mode": "detach",
  "command": [
    "env",
    "SANDBOX_ID=local-sandbox-id",
    "CONTROL_PLANE_URL=http://control-plane:8787",
    "SANDBOX_AUTH_TOKEN=...",
    "SESSION_CONFIG={...}",
    "python",
    "-m",
    "sandbox_runtime.entrypoint"
  ]
}
```

Configuration:

- `OI_AW_GATEWAY_URL`: gateway HTTP base URL
- `OI_AW_GATEWAY_TARGET`: target name, default `open-inspect`
- `OI_AW_GATEWAY_TOKEN`: optional bearer token for `aw-gateway` HTTP auth

The adapter sends the standard aw-gateway success envelope and treats `ok: false` as a provider
failure. The detached `operation_id` is persisted as the provider object id for audit/debugging.

The repository includes local sample artifacts for this target:

- `packages/self-hosted-control/examples/aw-gateway/Containerfile`
- `packages/self-hosted-control/examples/aw-gateway/aw-gateway.open-inspect.toml`
- `packages/self-hosted-control/scripts/aw-gateway-contract-smoke.sh`
- `packages/self-hosted-control/scripts/aw-gateway-smoke.sh`
- `docs/SELF_HOSTED_AW_GATEWAY_SMOKE.md`

The contract smoke starts the real `aw-gateway` HTTP daemon from the adjacent `../aw-gateway`
checkout with a fake local runtime. It verifies the adapter request shape without a container
runtime or hosted services. The full smoke uses a local container runtime and the sample sandbox
image to verify the actual container path. The full smoke injects `OPENINSPECT_SKIP_GIT_SYNC=1`
through local secret resolution so the sandbox boots without cloning a remote GitHub or GitLab
repository.

That means the selected `aw-gateway` target image must already contain:

- Python
- `sandbox_runtime`
- Node.js
- OpenCode
- Git
- any tools expected by the sandbox runtime

The sandbox runtime continues to start OpenCode and connect back to:

```text
/sessions/:sessionId/ws?type=sandbox
```

### Networking

The sandbox opens an outbound WebSocket to the control plane. This keeps the model simple for local
networks, VPNs, and hosts where inbound container routing is awkward.

Browser clients connect to:

```text
/sessions/:sessionId/ws
```

Sandbox bridge connections connect to:

```text
/sessions/:sessionId/ws?type=sandbox
```

### Web App

The existing Next.js web app can run against the self-hosted control plane by setting:

- `CONTROL_PLANE_URL=http://127.0.0.1:8787`
- `NEXT_PUBLIC_WS_URL=ws://127.0.0.1:8787`
- `OI_WEB_AUTH_MODE=local`
- `NEXT_PUBLIC_OI_WEB_AUTH_MODE=local`

Local auth uses a NextAuth credentials provider that creates the configured single-tenant user
without calling GitHub. The default cloud mode still uses GitHub OAuth.

### Secrets

The self-hosted runtime stores secret values as AES-256-GCM ciphertext in SQLite. Secret routes
require `OI_SELF_HOSTED_SECRET_KEY`.

The model is:

- master key from `OI_SELF_HOSTED_SECRET_KEY`
- AES-GCM encrypted secret values in SQLite
- repo-scoped secret resolution when spawning a sandbox
- no secret values in event logs
- no secret values in HTTP list/update responses
- no secret values in provider operation audit rows

The supported secret API mirrors the web settings routes:

- `GET /secrets`
- `PUT /secrets`
- `DELETE /secrets/:key`
- `GET /repos/:provider/:owner/:name/secrets`
- `PUT /repos/:provider/:owner/:name/secrets`
- `DELETE /repos/:provider/:owner/:name/secrets/:key`

Global secrets are resolved first. Repo-scoped secrets override global secrets with the same key.
The merged result is passed to the sandbox provider as user environment variables before system
environment variables are added.

### Media

Sandbox media uploads replace hosted object storage for screenshots and videos.

The local media API is:

- `POST /sessions/:id/media`
- `GET /sessions/:id/media/:artifactId`

Uploads are authenticated with the persisted sandbox bearer token. The upload endpoint accepts
multipart form data with:

- `file`
- `artifactType=screenshot|video`
- optional metadata fields such as viewport or dimensions

The control plane writes bytes to `OI_SELF_HOSTED_MEDIA_ROOT`, creates a durable `artifacts` row,
and appends an `artifact` event. Download responses support byte ranges so videos can be streamed by
browsers.

### Source Control

Self-hosted source control is provider-explicit at the local repo boundary:

```text
OI_LOCAL_REPOS=github:owner/repo:main,gitlab:group/project:trunk
```

The daemon models GitHub and GitLab locally without calling either API in default tests:

- `GET /repos` includes the configured provider
- `GET /repos/:provider/:owner/:name/branches` reads local config
- `POST /sessions` requires `repoProvider`, `repoOwner`, and `repoName`
- the web app carries repository selections as `provider:owner/name` keys and proxies branch and
  secret requests through provider-explicit routes
- session list/detail payloads include `repoProvider`, and the web sidebar uses it when building
  repository and branch links
- `POST /sessions/:id/scm-credentials` returns sandbox git-helper credentials from encrypted
  repo/global secrets
- `POST /sessions/:id/pr` persists a pull-request or merge-request artifact and returns a manual
  provider URL

The credential broker expects provider-specific secrets:

- GitHub: `GITHUB_TOKEN`, returned with username `x-access-token`
- GitLab: `GITLAB_TOKEN`, returned with username `oauth2`

Private GitLab instances are first-class configuration, not special cases:

- `OI_GITLAB_WEB_BASE_URL` controls manually generated merge-request URLs
- `OI_GITLAB_API_BASE_URL` controls outbound note/status callback calls
- `OI_GITLAB_WEBHOOK_SECRET` verifies inbound `X-Gitlab-Token` when configured
- repo/global `GITLAB_TOKEN` secrets scope API callbacks and sandbox clone credentials

The PR/MR route intentionally persists a local artifact instead of calling hosted APIs. Full API
creation can be layered behind the same local SCM boundary later, with mocked provider tests by
default and manually enabled integration tests only when credentials are supplied.

### Model Preferences

The self-hosted control plane owns the model preference route used by the web app:

- `GET /model-preferences`
- `PUT /model-preferences`

The preference row is persisted in SQLite. The daemon returns the shared default model list when no
preference has been saved, validates submitted model IDs against the known model set, deduplicates
valid IDs in request order, and rejects empty model sets.

GitLab ingress starts as a normalized local endpoint:

- `POST /integrations/gitlab/events`
- `POST /integrations/gitlab/webhook`
- raw inbound payload persisted in SQLite `integration_events`
- project path mapped to provider-explicit local repo config
- webhook token verification through `OI_GITLAB_WEBHOOK_SECRET`
- bot-command extraction from notes/comments and merge-request payloads
- prompt-to-session creation through the same durable session path as the web app
- optional GitLab API callbacks, gated by `OI_GITLAB_ENABLE_CALLBACKS` and `GITLAB_TOKEN`
- idempotent duplicate delivery handling through the external GitLab webhook/event ID

Default tests exercise the webhook and callback logic with dummy local APIs. They do not call a live
GitLab instance.

### Microsoft Teams

Microsoft Teams is a bot integration, not part of the core session runtime.

Teams ingress starts as a normalized local endpoint:

- `POST /integrations/teams/messages`
- `POST /integrations/teams/activities`
- raw inbound payload persisted in SQLite `integration_events`
- team/channel/conversation/message IDs retained in the event payload
- Bot Framework-style message activity parsing
- optional shared-secret verification through `OI_TEAMS_ACTIVITY_SECRET`
- explicit repository routing through `channelData.openInspect.repo`
- prompt-to-session creation through the same durable session path as the web app
- optional dummy/local callback through `OI_TEAMS_CALLBACK_URL`
- idempotent duplicate delivery handling through the Teams activity/message ID

Microsoft Entra ID/Bot Framework JWT validation, Bot Framework token acquisition, and direct
conversation replies live in the thin `packages/teams-bot` adapter in front of this route. Teams app
registration, app manifest upload, and tenant-level proactive installation are deployment concerns
outside the local daemon. Default tests exercise the adapter and control-plane routes with dummy
local APIs and fake JWKS metadata. Slack and Linear workers should not be ported first; future
adapters should use the same durable integration-event table and local session creation path.

## Local API Surface

The self-hosted control plane starts with the API subset needed for local operation:

- `GET /health`
- `GET /repos`
- `GET /integrations/events`
- `POST /integrations/gitlab/events`
- `POST /integrations/gitlab/webhook`
- `POST /integrations/teams/messages`
- `POST /integrations/teams/activities`
- `GET /repos/:provider/:owner/:name/branches`
- `GET /secrets`
- `PUT /secrets`
- `DELETE /secrets/:key`
- `GET /repos/:provider/:owner/:name/secrets`
- `PUT /repos/:provider/:owner/:name/secrets`
- `DELETE /repos/:provider/:owner/:name/secrets/:key`
- `POST /sessions`
- `GET /sessions`
- `GET /sessions/:id`
- `PATCH /sessions/:id/title`
- `POST /sessions/:id/archive`
- `POST /sessions/:id/unarchive`
- `GET /sessions/:id/children`
- `GET /sessions/:id/participants`
- `POST /sessions/:id/participants` with `requesterUserId`; only owners can add members/viewers
- `POST /sessions/:id/prompt` with `authorId`; viewers are read-only
- `POST /sessions/:id/pr`
- `POST /sessions/:id/ws-token`
- `GET /sessions/:id/events`
- `GET /sessions/:id/messages`
- `POST /sessions/:id/scm-credentials`
- `POST /sessions/:id/media`
- `GET /sessions/:id/media/:artifactId`
- `GET /sessions/:id/ws`

Routes for child-session creation, automations, hosted PR/MR API creation, and bot callbacks are
later phases.

## Failure Model

The daemon must tolerate:

- process restart
- browser WebSocket reconnect
- sandbox WebSocket reconnect
- prompt queued before sandbox connection
- sandbox spawn failure
- repeated sandbox event delivery
- interrupted message processing
- daemon restart while a sandbox row still says live

Event persistence is append-only. The session actor can replay persisted events to newly subscribed
clients.

On daemon startup, the SQLite recovery pass:

- moves `processing` messages back to `pending`
- clears persisted `is_processing`
- marks previously live sandbox states as `stale`

When a prompt is sent to a session whose sandbox is `stale`, `stopped`, or `failed`, the actor
creates a replacement sandbox instead of waiting on an in-memory connection that no longer exists.

## Local-Only Testing Policy

Tests for this package must not call third-party backends.

Allowed:

- SQLite temp files
- loopback HTTP/WebSocket tests
- mocked sandbox providers
- local `aw-gateway` contract tests when explicitly enabled

Not allowed in default tests:

- Modal
- Daytona
- Cloudflare
- GitHub API
- GitLab API
- Slack
- Linear
- Microsoft Graph or Teams APIs
