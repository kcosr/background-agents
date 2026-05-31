# Fork Notes

This is a slop fork for experiments around running Open-Inspect locally. The fork keeps the core
background-agent product shape, but adds a self-hosted runtime that replaces the hosted
Cloudflare/Modal execution path with local services you can run on your own network.

This document is the current-state ledger for the fork: what changed, which upstream behaviors are
displaced, what is incomplete, how the new pieces fit together, and how the AW Gateway integration
works.

## Executive Summary

- The new local control plane is `packages/self-hosted-control`, a Rust daemon backed by SQLite.
- The local sandbox data plane uses AW Gateway plus a local Podman/Docker-compatible container
  runtime instead of Modal.
- The web app can run against either the existing hosted control plane or the new local daemon by
  changing environment variables.
- Local durability lives in SQLite and the filesystem, not Cloudflare D1, Durable Objects, or R2.
- Local collaboration uses durable session participants with `owner`, `member`, and `viewer` roles.
- GitHub and private GitLab are modeled through provider-explicit local repo config, encrypted
  repo/global tokens, and a sandbox credential broker.
- GitLab and Microsoft Teams integrations have local ingress/adapters with dummy/local smoke
  coverage, but live tenant/app setup is still deployment work.
- Model providers are not removed. OpenCode/OpenAI/Anthropic-style model calls still happen from
  inside the sandbox when credentials are provided.

## Hosted Pieces This Fork Replaces

Upstream Open-Inspect is built around these hosted components:

| Upstream component                     | What it does upstream                                  | Local replacement in this fork                                  |
| -------------------------------------- | ------------------------------------------------------ | --------------------------------------------------------------- |
| Cloudflare Workers                     | Control-plane HTTP API and bot worker hosting          | `packages/self-hosted-control` Rust daemon                      |
| Cloudflare Durable Objects             | Per-session actor, WebSocket hub, session coordination | In-process Rust session actors with SQLite as source of truth   |
| Cloudflare D1                          | Hosted session/repo/secret indexes                     | Local SQLite database                                           |
| Cloudflare R2                          | Screenshot/video artifact bytes                        | Local filesystem under `OI_SELF_HOSTED_MEDIA_ROOT`              |
| Modal                                  | Sandbox creation and hosted data-plane runtime         | AW Gateway target plus Podman/Docker container                  |
| Optional Vercel/Cloudflare web hosting | Hosted Next.js web app                                 | Local Next.js dev/server deployment, or any private web hosting |

The hosted code is still present in the repository. The fork adds a sibling self-hosted path rather
than deleting the upstream Cloudflare/Modal path.

## High-Level Architecture

```mermaid
flowchart LR
  Browser[Browser / Next.js web app]
  CP[self-hosted-control Rust daemon]
  DB[(SQLite)]
  Media[(Local media directory)]
  Gateway[AW Gateway HTTP API]
  Runtime[Podman/Docker sandbox container]
  Supervisor[sandbox_runtime.entrypoint]
  Agent[OpenCode / model backend]

  Browser <-->|HTTP + WebSocket| CP
  CP <-->|read/write| DB
  CP <-->|artifact bytes| Media
  CP -->|POST /api/v1/run| Gateway
  Gateway -->|detached run| Runtime
  Runtime --> Supervisor
  Supervisor <-->|sandbox WebSocket| CP
  Supervisor --> Agent
```

SQLite is the durable boundary. Actors in the Rust daemon coordinate live WebSockets, prompt
dispatch, typing/presence, and sandbox connections, but canonical state is written to SQLite before
it is broadcast.

## Repository Layout Added By This Fork

| Path                                                                | Purpose                                                                                                                         |
| ------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------- |
| `FORK.md`                                                           | This current-state fork ledger.                                                                                                 |
| `packages/self-hosted-control/`                                     | Rust local control plane, SQLite storage, WebSockets, session actors, secrets, media, integrations, SCM, and sandbox providers. |
| `packages/self-hosted-control/examples/aw-gateway/`                 | Sample sandbox image and AW Gateway target config.                                                                              |
| `packages/self-hosted-control/scripts/aw-gateway-contract-smoke.sh` | Local contract smoke against the real AW Gateway HTTP daemon and a fake runtime.                                                |
| `packages/self-hosted-control/scripts/aw-gateway-smoke.sh`          | Dry-run/full local AW Gateway smoke harness.                                                                                    |
| `packages/teams-bot/`                                               | Thin Microsoft Teams/Bot Framework adapter package.                                                                             |
| `packages/web/e2e/self-hosted-local.spec.ts`                        | Playwright smoke for local web/self-hosted control flow.                                                                        |
| `docs/SELF_HOSTED_ARCHITECTURE.md`                                  | Detailed self-hosted architecture notes.                                                                                        |
| `docs/SELF_HOSTED_AW_GATEWAY_SMOKE.md`                              | Operator-focused AW Gateway smoke instructions.                                                                                 |
| `docs/integrations/SELF_HOSTED_GITLAB_TEAMS.md`                     | GitLab and Teams integration notes.                                                                                             |

Removed:

- `TEMP_LOCAL_MULTI_USER_AW_GATEWAY_POC.md`, which was a temporary planning note.
- `docs/SELF_HOSTED_MIGRATION.md`, which was phase-planning documentation now superseded by this
  current-state fork ledger.

## Runtime Deployment Shapes

```mermaid
flowchart TB
  subgraph UpstreamHosted["Upstream hosted shape"]
    WebHosted[Next.js web]
    CF[Cloudflare Worker control plane]
    DO[Durable Object per session]
    D1[(D1)]
    R2[(R2)]
    Modal[Modal sandbox/data plane]
    WebHosted --> CF --> DO
    DO --> D1
    DO --> R2
    DO --> Modal
  end

  subgraph ForkLocal["Fork local/self-hosted shape"]
    WebLocal[Next.js web]
    Rust[self-hosted-control]
    SQLite[(SQLite)]
    FS[(Filesystem media)]
    AW[AW Gateway]
    Container[Local sandbox container]
    WebLocal --> Rust
    Rust --> SQLite
    Rust --> FS
    Rust --> AW --> Container
  end
```

The self-hosted shape is not a compatibility shim inside the Cloudflare Durable Object code. It is a
separate local runtime package that reuses shared protocol/types and the existing sandbox runtime
contract.

## Self-Hosted Control Plane

`packages/self-hosted-control` owns the local server process.

Default configuration:

| Variable                          | Default                                     | Purpose                                                         |
| --------------------------------- | ------------------------------------------- | --------------------------------------------------------------- |
| `OI_SELF_HOSTED_ADDR`             | `127.0.0.1:8787`                            | HTTP/WebSocket listen address.                                  |
| `OI_SELF_HOSTED_DB`               | `.open-inspect/self-hosted-control.sqlite3` | SQLite database path.                                           |
| `OI_SELF_HOSTED_MEDIA_ROOT`       | `.open-inspect/media`                       | Local artifact byte storage.                                    |
| `OI_SELF_HOSTED_CONTROL_URL`      | derived from listen address                 | URL passed into sandboxes.                                      |
| `OI_SELF_HOSTED_SECRET_KEY`       | unset                                       | 32-byte base64 or 64-char hex master key for encrypted secrets. |
| `OI_SELF_HOSTED_SANDBOX_PROVIDER` | `mock`                                      | `mock` or `aw-gateway`.                                         |
| `OI_LOCAL_REPOS`                  | `github:local/workspace:main`               | Comma-separated local repo catalog.                             |

The daemon persists:

- sessions
- participants and roles
- WebSocket token hashes
- messages
- append-only sandbox event history
- sandbox lifecycle state
- provider operation audit rows
- artifacts and media metadata
- encrypted global secrets
- encrypted repo-scoped secrets
- model preferences
- integration events

On startup the daemon normalizes interrupted state: processing messages are moved back to pending,
persisted processing flags are cleared, and previously live sandboxes are marked stale so the next
prompt can spawn a replacement.

## Session And Collaboration Model

```mermaid
sequenceDiagram
  participant A as Alice browser
  participant CP as self-hosted-control
  participant DB as SQLite
  participant B as Bob browser

  A->>CP: POST /sessions
  CP->>DB: create session + owner participant
  A->>CP: POST /sessions/:id/participants Bob member/viewer
  CP->>DB: persist participant role
  A->>CP: POST /sessions/:id/ws-token
  CP->>DB: verify participant and persist token hash
  A->>CP: WebSocket subscribe
  B->>CP: POST /sessions/:id/ws-token
  CP->>DB: verify Bob participant
  B->>CP: WebSocket subscribe
  A->>CP: prompt / typing / presence
  CP->>DB: persist message/event
  CP-->>A: broadcast
  CP-->>B: broadcast
```

Roles:

| Role     | Capabilities                                                                                                    |
| -------- | --------------------------------------------------------------------------------------------------------------- |
| `owner`  | Created with the session. Can add participants, rename, archive, unarchive, prompt, stop, and read.             |
| `member` | Can connect, read history, prompt, stop, and update presence.                                                   |
| `viewer` | Can connect, read history, and update presence. Cannot prompt, stop, warm the sandbox, or mutate session state. |

This is a change from a looser shared-session model. Local self-hosted sessions require an existing
participant row before a user can obtain a WebSocket token.

## AW Gateway Integration

AW Gateway is the local sandbox launcher for the self-hosted path. The Rust daemon does not start
containers directly. It calls AW Gateway's HTTP API, and AW Gateway owns the target configuration,
workspace path, bootstrap helpers, container lifecycle, and local runtime details.

```mermaid
sequenceDiagram
  participant User as Browser
  participant Actor as Session actor
  participant DB as SQLite
  participant AW as AW Gateway
  participant C as Container
  participant SR as sandbox_runtime

  User->>Actor: send prompt
  Actor->>DB: persist message pending
  Actor->>DB: ensure sandbox row + auth token
  Actor->>AW: POST /api/v1/run target=open-inspect mode=detach
  AW->>C: start ephemeral container
  C->>SR: env ... python3 -m sandbox_runtime.entrypoint
  SR->>Actor: WebSocket /sessions/:id/ws?type=sandbox
  Actor->>DB: mark sandbox ready
  Actor->>SR: dispatch prompt command
  SR->>Actor: normalized events + ACKs
  Actor->>DB: append events / update message state
  Actor-->>User: broadcast session updates
```

Control-plane configuration:

| Variable                                     | Purpose                                                             |
| -------------------------------------------- | ------------------------------------------------------------------- |
| `OI_SELF_HOSTED_SANDBOX_PROVIDER=aw-gateway` | Selects the AW Gateway provider instead of the mock provider.       |
| `OI_AW_GATEWAY_URL=http://127.0.0.1:8080`    | AW Gateway HTTP base URL. Required for the AW Gateway provider.     |
| `OI_AW_GATEWAY_TARGET=open-inspect`          | AW Gateway target name. Defaults to `open-inspect`.                 |
| `OI_AW_GATEWAY_TOKEN=...`                    | Optional bearer token for AW Gateway `[http.auth] type = "bearer"`. |

The adapter is implemented in `packages/self-hosted-control/src/sandbox.rs` as
`AwGatewaySandboxProvider`. Its request is:

```http
POST /api/v1/run
Authorization: Bearer <OI_AW_GATEWAY_TOKEN>   # when configured
Content-Type: application/json
```

Body shape:

```json
{
  "target": "open-inspect",
  "session_id": "local-sandbox-id",
  "mode": "detach",
  "command": ["env", "...", "bash", "-lc", "..."]
}
```

The command starts the existing Open-Inspect sandbox runtime with environment variables injected in
front of it:

```bash
env \
  <resolved user/repo/global secrets> \
  SANDBOX_ID=<sandbox id> \
  CONTROL_PLANE_URL=<self-hosted-control URL> \
  SANDBOX_AUTH_TOKEN=<sandbox bearer token> \
  SESSION_CONFIG=<json session config> \
  REPO_OWNER=<owner> \
  REPO_NAME=<repo> \
  VCS_HOST=github.com|gitlab.com \
  bash -lc 'mkdir -p /root/.aw-gateway && exec python3 -m sandbox_runtime.entrypoint >>/root/.aw-gateway/open-inspect-runtime.log 2>&1'
```

`SESSION_CONFIG` currently includes:

```json
{
  "session_id": "session id",
  "repo_provider": "github|gitlab",
  "repo_owner": "owner",
  "repo_name": "repo",
  "branch": "branch or null",
  "provider": "model provider",
  "model": "provider-stripped model id"
}
```

The adapter treats non-2xx HTTP responses as provider failures. If AW Gateway returns a JSON
envelope with `ok: false`, the adapter also fails the spawn. On success it persists the returned
`operation_id`, `id`, or `containerId` as the provider object id for audit/debugging and marks the
sandbox state as `spawning` until the sandbox runtime connects back.

### AW Gateway Target

The sample target is
`packages/self-hosted-control/examples/aw-gateway/aw-gateway.open-inspect.toml`.

Important settings:

- HTTP enabled on `127.0.0.1:8080`.
- Bearer auth token placeholder `change-me`.
- Enabled actions: `status`, `targets`, `run`, `stop`, `remove`.
- Target name: `open-inspect`.
- Target image: `open-inspect/sandbox-runtime:local`.
- Target mode: ephemeral.
- Workspace path: `{home}/.cache/aw-gateway/workspaces/{target}-{session_id}`.
- Runtime type in the sample config: Docker-compatible.
- Container user/home: `root` and `/root`.
- AW Gateway bootstrap/agent/SSH helper mounts are expected.

The sample sandbox image is `packages/self-hosted-control/examples/aw-gateway/Containerfile`. It
includes:

- Ubuntu 24.04 base
- Python and `packages/sandbox-runtime`
- OpenCode
- Node.js 22, pnpm, Bun
- code-server
- ttyd
- agent-browser
- Git
- the Open-Inspect git credential helper

### AW Gateway Smoke Coverage

There are two local smoke paths:

| Script                                                              | What it proves                                                                                                                                      | What it does not prove                                                   |
| ------------------------------------------------------------------- | --------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------ |
| `packages/self-hosted-control/scripts/aw-gateway-contract-smoke.sh` | The real AW Gateway HTTP daemon accepts the adapter's `POST /api/v1/run` shape, bearer auth, target, detached mode, command, and required env vars. | Does not start a real container or prove OpenCode/model execution.       |
| `packages/self-hosted-control/scripts/aw-gateway-smoke.sh --run`    | Starts local AW Gateway, self-hosted-control, a local container runtime, the sample image, and verifies the container/sandbox callback path.        | A successful model completion still requires explicit model credentials. |

Default tests do not call AW Gateway, Modal, Cloudflare, GitHub, GitLab, Teams, Microsoft Graph, or
hosted model APIs. Live/provider tests are opt-in and local-first.

## Source Control And Secrets

Local repository config is provider-explicit:

```bash
OI_LOCAL_REPOS=github:acme/api:main,gitlab:platform/service:trunk
```

The web app and daemon use provider-explicit routes for repository operations:

```text
GET /repos
GET /repos/:provider/:owner/:name/branches
GET /repos/:provider/:owner/:name/secrets
PUT /repos/:provider/:owner/:name/secrets
DELETE /repos/:provider/:owner/:name/secrets/:key
```

Sandbox clone/fetch/push credentials are brokered by:

```text
POST /sessions/:id/scm-credentials
```

The sandbox authenticates with `SANDBOX_AUTH_TOKEN`. The daemon resolves encrypted secrets and
returns provider-appropriate credentials:

| Provider | Secret key     | Username returned to git helper |
| -------- | -------------- | ------------------------------- |
| GitHub   | `GITHUB_TOKEN` | `x-access-token`                |
| GitLab   | `GITLAB_TOKEN` | `oauth2`                        |

Secret values are encrypted in SQLite using `OI_SELF_HOSTED_SECRET_KEY`. List/update/delete routes
return keys only. Provider operation audit records store secret key names/counts, not values.

## Media And Artifacts

The self-hosted media path replaces hosted object storage:

```text
POST /sessions/:id/media
GET  /sessions/:id/media/:artifactId
```

Uploads are sandbox-authenticated. The daemon writes bytes to `OI_SELF_HOSTED_MEDIA_ROOT`, records
artifact metadata in SQLite, appends an artifact event, and serves downloads with byte-range support
for videos.

PR/MR creation is currently local-artifact based:

```text
POST /sessions/:id/pr
```

It persists a pull-request or merge-request artifact and returns a manual provider URL. It does not
yet call GitHub or GitLab hosted PR/MR creation APIs.

## Web App Changes

The existing Next.js app can point at the self-hosted daemon:

```bash
CONTROL_PLANE_URL=http://127.0.0.1:8787
NEXT_PUBLIC_WS_URL=ws://127.0.0.1:8787
OI_WEB_AUTH_MODE=local-users
NEXT_PUBLIC_OI_WEB_AUTH_MODE=local-users
```

Important web changes:

- local/local-users auth paths for self-hosted development
- provider-explicit repo keys and routes
- session participant access UI
- viewer read-only composer behavior
- WebSocket client id fallback for local HTTP environments without `crypto.randomUUID()`
- event dedupe for repeated renderable session events
- self-hosted Playwright config and local browser smoke

## GitLab Integration

GitLab support is designed for private GitLab instances.

Configuration:

| Variable                          | Purpose                                                      |
| --------------------------------- | ------------------------------------------------------------ |
| `OI_GITLAB_WEB_BASE_URL`          | Base URL for generated manual MR links.                      |
| `OI_GITLAB_API_BASE_URL`          | Base URL for optional note/status callback API calls.        |
| `OI_GITLAB_WEBHOOK_SECRET`        | Optional `X-Gitlab-Token` verification secret.               |
| `OI_GITLAB_ENABLE_CALLBACKS=true` | Enables optional callbacks when `GITLAB_TOKEN` is available. |

Routes:

```text
POST /integrations/gitlab/events
POST /integrations/gitlab/webhook
```

The daemon persists raw inbound payloads in `integration_events`, maps project paths to configured
local GitLab repos, creates sessions through the same durable session path as the web app, and
optionally posts dummy/local-tested callback notes/statuses through the configured GitLab API base.

Current limitation: full GitLab OAuth/App installation management and hosted MR API creation are not
implemented.

## Microsoft Teams Integration

Teams support is split into two layers:

- `packages/self-hosted-control` exposes normalized local ingress/activity routes.
- `packages/teams-bot` is a thin Bot Framework-facing adapter for auth validation, repo routing,
  control-plane forwarding, and reply calls.

Routes:

```text
POST /integrations/teams/messages
POST /integrations/teams/activities
```

Configuration:

| Variable                   | Purpose                                                         |
| -------------------------- | --------------------------------------------------------------- |
| `OI_TEAMS_ACTIVITY_SECRET` | Optional local shared-secret verification for activity ingress. |
| `OI_TEAMS_CALLBACK_URL`    | Optional dummy/local callback endpoint.                         |

Current limitation: Teams app manifest packaging, tenant installation, live Bot Framework tenant
testing, Microsoft Graph proactive install flows, and production app registration are not complete.

## Local API Surface

The self-hosted daemon currently covers:

```text
GET    /health
GET    /repos
GET    /integrations/events
POST   /integrations/gitlab/events
POST   /integrations/gitlab/webhook
POST   /integrations/teams/messages
POST   /integrations/teams/activities
GET    /repos/:provider/:owner/:name/branches
GET    /secrets
PUT    /secrets
DELETE /secrets/:key
GET    /repos/:provider/:owner/:name/secrets
PUT    /repos/:provider/:owner/:name/secrets
DELETE /repos/:provider/:owner/:name/secrets/:key
POST   /sessions
GET    /sessions
GET    /sessions/:id
PATCH  /sessions/:id/title
POST   /sessions/:id/archive
POST   /sessions/:id/unarchive
GET    /sessions/:id/children
GET    /sessions/:id/participants
POST   /sessions/:id/participants
POST   /sessions/:id/prompt
POST   /sessions/:id/pr
POST   /sessions/:id/ws-token
GET    /sessions/:id/events
GET    /sessions/:id/messages
POST   /sessions/:id/scm-credentials
POST   /sessions/:id/media
GET    /sessions/:id/media/:artifactId
GET    /sessions/:id/ws
GET    /model-preferences
PUT    /model-preferences
```

## What Is Broken, Lost, Or Not Yet At Parity

This fork is not at full parity with every upstream deployment path.

- Hosted Cloudflare/Modal deployment is still in the repo, but the new local path is a separate
  implementation and can drift from upstream behavior.
- Hosted PR/MR API creation is not implemented in self-hosted mode.
- Full GitLab OAuth/App installation management is not implemented.
- GitLab callbacks are optional and locally/mock tested; live private-GitLab smoke requires real
  credentials and deployment-specific configuration.
- Teams support is adapter/ingress level, not a complete packaged tenant deployment.
- Slack and Linear are not ported into the self-hosted daemon path.
- Local auth is not a full organization identity provider or group authorization system.
- The AW Gateway full smoke requires a working local container runtime and the
  `open-inspect/sandbox-runtime:local` image.
- A successful end-to-end model answer requires explicit provider credentials inside the sandbox
  secret flow.
- Default tests intentionally avoid third-party backends, so live provider coverage is manual or
  opt-in.

## Recommended Next Work

1. Keep this document as the source of truth for fork status.
2. Finish a repeatable full AW Gateway container smoke on the target host.
3. Decide the real identity provider boundary for self-hosted deployments.
4. Add hosted PR/MR API creation behind the provider-explicit SCM abstraction.
5. Package the Teams bot deployment story around a real tenant/app registration.
6. Decide whether Slack/Linear should be ported or left hosted-only.

## Related Docs

- [Self-Hosted Architecture](docs/SELF_HOSTED_ARCHITECTURE.md)
- [Self-Hosted AW Gateway Smoke](docs/SELF_HOSTED_AW_GATEWAY_SMOKE.md)
- [Self-Hosted GitLab and Teams](docs/integrations/SELF_HOSTED_GITLAB_TEAMS.md)
