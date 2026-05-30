# Temporary POC Design: Local Multi-User Identity + aw-gateway OpenCode Runtime

This note captures the next practical POC steps. It is intentionally temporary and should be
replaced by formal architecture docs if the approach proves useful.

## Goal

Run Open-Inspect locally in self-hosted mode with:

- multiple fake/local users for collaboration testing
- distinct participant identity, presence, and message attribution in the web UI
- a real local `aw-gateway` sandbox container
- `sandbox_runtime.entrypoint` running inside the container
- OpenCode installed in the sandbox image
- a simple real-agent smoke test through the web UI

## Current Understanding

Open-Inspect has three relevant layers:

- **Web app**: login/session UI, chat UI, collaboration, participant display.
- **Self-hosted control plane**: durable session state, WebSockets, participants, messages, events,
  secrets, media, sandbox lifecycle.
- **Sandbox runtime**: connects back to the control plane, receives prompt commands, invokes the
  coding backend, and emits normalized sandbox events.

OpenCode should remain an execution backend inside the sandbox runtime. The control plane should
continue to speak the Open-Inspect sandbox protocol rather than OpenCode-specific APIs directly.

## Implementation Status

Completed locally:

- `local-users` auth mode in the web app.
- Stable local IDs such as `local:alice` from username sign-in.
- Durable participant roles: `owner`, `member`, and `viewer`.
- Owner-only participant add API and web UI for local members/viewers.
- Viewer read-only composer behavior in the session UI.
- Alice/Bob Playwright smoke with two browser contexts against the self-hosted mock sandbox
  provider.
- `aw-gateway` dry-run and real HTTP contract smoke through `POST /api/v1/run`.

Remaining for the real container path on this host:

- Build or load `open-inspect/sandbox-runtime:local` into the selected local container runtime.
- Run `packages/self-hosted-control/scripts/aw-gateway-smoke.sh --run` after the image exists.
- Run an opt-in real model smoke only after provider credentials are intentionally supplied.

## Track 1: Temporary Local Multi-User Identity

The fastest way to test collaboration is to add a local credentials mode that lets a tester choose a
fake user identity at sign-in time.

Proposed mode:

```bash
OI_WEB_AUTH_MODE=local-users
NEXT_PUBLIC_OI_WEB_AUTH_MODE=local-users
```

Expected behavior:

- Show a local sign-in form with `username`, `display name`, and optional `email`.
- Accept the values without a password.
- Normalize `username` into a stable app user ID such as `local:alice`.
- Reuse the existing NextAuth session/JWT plumbing initially, even if the internal temporary fields
  are still named `githubUserId` and `githubLogin`.
- Pass the values through existing session creation and WebSocket token APIs.

Example users:

```text
username: alice
name: Alice
email: alice@example.test

username: bob
name: Bob
email: bob@example.test
```

Expected result:

- Alice and Bob can sign in from separate browser profiles.
- The owner can add another local user to the durable session roster before that user connects.
- Presence shows both users.
- Messages are attributed to the correct participant.
- Both users see the shared event stream in real time.

Security note: this is not real authentication. It is self-identification for local/private testing
only. Do not expose this mode to an untrusted network.

## Track 2: Real aw-gateway + OpenCode Sandbox

The local runtime POC should use the existing self-hosted control-plane `aw-gateway` provider.

Required pieces:

- local `../aw-gateway` checkout or installed `aw-gateway` binary
- local container runtime, probably Podman or Docker
- `aw-gateway` target named `open-inspect`
- sandbox image containing:
  - Python
  - Node.js
  - Git
  - OpenCode
  - `sandbox_runtime`
  - any browser/runtime tools expected by Open-Inspect

Relevant existing files:

- `packages/self-hosted-control/examples/aw-gateway/Containerfile`
- `packages/self-hosted-control/examples/aw-gateway/aw-gateway.open-inspect.toml`
- `packages/self-hosted-control/scripts/aw-gateway-contract-smoke.sh`
- `packages/self-hosted-control/scripts/aw-gateway-smoke.sh`
- `docs/SELF_HOSTED_AW_GATEWAY_SMOKE.md`

Expected environment shape:

```bash
OI_SELF_HOSTED_SANDBOX_PROVIDER=aw-gateway
OI_AW_GATEWAY_URL=http://127.0.0.1:<gateway-port>
OI_AW_GATEWAY_TARGET=open-inspect
OI_AW_GATEWAY_TOKEN=<optional-local-token>
CONTROL_PLANE_URL=http://127.0.0.1:<control-plane-port>
NEXT_PUBLIC_WS_URL=ws://127.0.0.1:<control-plane-port>
```

Secrets/model credentials:

- Store model credentials through the self-hosted secret API/UI where possible.
- For clone access, use repo/global `GITHUB_TOKEN` or `GITLAB_TOKEN`.
- For an initial smoke, use a local/no-clone path if supported, or a test repo with minimal
  credentials.

## Recommended Sequence

1. Add `local-users` auth mode in the web app.
2. Add or adjust tests for local-user session identity shape.
3. Run the web app and self-hosted control plane locally.
4. Verify Alice/Bob collaboration without depending on a real agent backend.
5. Run the aw-gateway contract smoke.
6. Build or load the `aw-gateway` sandbox image.
7. Run the full aw-gateway container smoke.
8. Start a real web session and verify the sandbox connects back.
9. Send a trivial prompt through the UI.
10. Verify normalized sandbox events stream into the session timeline.

## POC Success Criteria

- Alice and Bob can both sign in as distinct local users.
- Alice can add Bob to a session, then Bob can join the same session.
- Presence, leave, idle/active status, and message attribution are correct.
- A real sandbox container starts through `aw-gateway`.
- The sandbox connects back to `self-hosted-control`.
- A prompt sent from the web UI reaches the sandbox runtime.
- OpenCode runs inside the sandbox and emits at least one normalized event.
- The web UI shows the resulting session events.

## Expected Gaps After POC

- Local-users mode is not secure authentication.
- Internal identity field names may still be GitHub-shaped.
- There is no provider-neutral identity abstraction yet.
- OpenCode remains the assumed backend inside the sandbox runtime.
- A formal backend adapter interface does not exist yet.
- Live model-provider credentials and private repo credentials need deployment-specific setup.
- Full aw-gateway container smoke still requires a built local sandbox image and usable container
  runtime storage.

## Longer-Term Direction

If this POC works, propose a maintainer-facing design that separates:

- app user identity
- external identity links
- SCM credentials
- repo/session authorization
- sandbox backend runtime adapters

GitHub OAuth can remain the default identity provider, while self-hosted deployments can eventually
use local, GitLab, OIDC, Entra, LDAP, or another provider without rewriting collaboration.
