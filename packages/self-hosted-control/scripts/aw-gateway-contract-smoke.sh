#!/usr/bin/env bash
set -euo pipefail

usage() {
  cat <<'EOF'
Usage: packages/self-hosted-control/scripts/aw-gateway-contract-smoke.sh

Local-only contract smoke for self-hosted-control -> real aw-gateway HTTP API.

This starts the real aw-gateway HTTP daemon from ../aw-gateway, but replaces the
container runtime with a local fake executable. It verifies the adapter request
shape against the real aw-gateway HTTP stack without Docker, Modal, Cloudflare,
GitHub, GitLab, Teams, Microsoft Graph, or model provider calls.

Environment:
  OI_SMOKE_AW_GATEWAY_BIN      default: ../aw-gateway/target/release/aw-gateway,
                                      then ../aw-gateway/target/debug/aw-gateway,
                                      then build with cargo
  OI_SMOKE_AW_GATEWAY_PORT     default: 18081
  OI_SMOKE_CONTROL_PORT        default: 18788
  OI_SMOKE_AW_GATEWAY_TOKEN    default: generated
  OI_SMOKE_REPO_PROVIDER       default: github
  OI_SMOKE_REPO_OWNER          default: local
  OI_SMOKE_REPO_NAME           default: workspace
  OI_SMOKE_REPO_BRANCH         default: main
  OI_SMOKE_TIMEOUT_SECONDS     default: 90
EOF
}

if [[ "${1:-}" == "-h" || "${1:-}" == "--help" ]]; then
  usage
  exit 0
fi
if [[ $# -gt 0 ]]; then
  echo "unknown argument: $1" >&2
  usage >&2
  exit 2
fi

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/../../.." && pwd)"
cd "$repo_root"

control_manifest="packages/self-hosted-control/Cargo.toml"
gateway_repo="../aw-gateway"

gateway_port="${OI_SMOKE_AW_GATEWAY_PORT:-18081}"
control_port="${OI_SMOKE_CONTROL_PORT:-18788}"
gateway_token="${OI_SMOKE_AW_GATEWAY_TOKEN:-$(openssl rand -hex 16 2>/dev/null || date +%s)}"
repo_provider="${OI_SMOKE_REPO_PROVIDER:-github}"
repo_owner="${OI_SMOKE_REPO_OWNER:-local}"
repo_name="${OI_SMOKE_REPO_NAME:-workspace}"
repo_branch="${OI_SMOKE_REPO_BRANCH:-main}"
smoke_user_id="${OI_SMOKE_USER_ID:-local-user}"
timeout_seconds="${OI_SMOKE_TIMEOUT_SECONDS:-90}"

require_command() {
  local command="$1"
  if ! command -v "$command" >/dev/null 2>&1; then
    echo "missing required command: $command" >&2
    exit 1
  fi
}

require_file() {
  local path="$1"
  if [[ ! -f "$path" ]]; then
    echo "missing required file: $path" >&2
    exit 1
  fi
}

select_gateway_bin() {
  if [[ -n "${OI_SMOKE_AW_GATEWAY_BIN:-}" ]]; then
    printf '%s\n' "$OI_SMOKE_AW_GATEWAY_BIN"
    return
  fi
  if [[ -x "$gateway_repo/target/release/aw-gateway" ]]; then
    printf '%s\n' "$gateway_repo/target/release/aw-gateway"
    return
  fi
  if [[ -x "$gateway_repo/target/debug/aw-gateway" ]]; then
    printf '%s\n' "$gateway_repo/target/debug/aw-gateway"
    return
  fi
  require_command cargo
  cargo build --manifest-path "$gateway_repo/Cargo.toml" --bin aw-gateway
  printf '%s\n' "$gateway_repo/target/debug/aw-gateway"
}

wait_http_ok() {
  local url="$1"
  local token="${2:-}"
  local deadline=$((SECONDS + timeout_seconds))
  while ((SECONDS < deadline)); do
    if [[ -n "$token" ]]; then
      if curl -fsS -H "Authorization: Bearer $token" "$url" >/dev/null 2>&1; then
        return 0
      fi
    elif curl -fsS "$url" >/dev/null 2>&1; then
      return 0
    fi
    sleep 0.5
  done
  echo "timed out waiting for $url" >&2
  return 1
}

json_field() {
  local field="$1"
  python3 -c 'import json,sys; print(json.load(sys.stdin)[sys.argv[1]])' "$field"
}

require_command curl
require_command python3
require_command cargo
require_file "$control_manifest"
require_file "$gateway_repo/Cargo.toml"
gateway_bin="$(select_gateway_bin)"
if [[ ! -x "$gateway_bin" ]]; then
  echo "aw-gateway binary is not executable: $gateway_bin" >&2
  exit 1
fi

tmp_dir="$(mktemp -d)"
gateway_config="$tmp_dir/gateway.toml"
database_path="$tmp_dir/self-hosted-control.sqlite3"
media_root="$tmp_dir/media"
fake_runtime="$tmp_dir/fake-runtime.py"
fake_state="$tmp_dir/fake-runtime-state.json"
fake_log="$tmp_dir/fake-runtime.log"
gateway_log="$tmp_dir/aw-gateway.log"
control_log="$tmp_dir/self-hosted-control.log"

cleanup() {
  set +e
  if [[ -n "${control_pid:-}" ]]; then kill "$control_pid" 2>/dev/null; wait "$control_pid" 2>/dev/null; fi
  if [[ -n "${gateway_pid:-}" ]]; then kill "$gateway_pid" 2>/dev/null; wait "$gateway_pid" 2>/dev/null; fi
  rm -rf "$tmp_dir"
}
trap cleanup EXIT

cat >"$fake_runtime" <<'PY'
#!/usr/bin/env python3
import json
import os
import sys
from pathlib import Path

state_path = Path(os.environ["AW_FAKE_RUNTIME_STATE"])
log_path = Path(os.environ["AW_FAKE_RUNTIME_LOG"])
user = os.environ.get("USER") or "user"
uid = str(os.getuid())


def log(record):
    with log_path.open("a", encoding="utf-8") as fh:
        fh.write(json.dumps(record, sort_keys=True) + "\n")


def load_state():
    if not state_path.exists():
        return None
    return json.loads(state_path.read_text(encoding="utf-8"))


def save_state(state):
    state_path.write_text(json.dumps(state, sort_keys=True), encoding="utf-8")


def parse_run(argv):
    labels = {}
    name = None
    image = None
    idx = 0
    while idx < len(argv):
        arg = argv[idx]
        if arg == "--name" and idx + 1 < len(argv):
            name = argv[idx + 1]
            idx += 2
            continue
        if arg == "--label" and idx + 1 < len(argv):
            key, _, value = argv[idx + 1].partition("=")
            labels[key] = value
            idx += 2
            continue
        if not arg.startswith("-"):
            image = arg
        idx += 1
    if not name:
        print("fake runtime run missing --name", file=sys.stderr)
        return 2
    save_state({"name": name, "image": image or "open-inspect/fake", "labels": labels, "running": True})
    log({"subcommand": "run", "argv": argv, "name": name, "labels": labels})
    return 0


def inspect_container(name):
    state = load_state()
    if not state or state["name"] != name:
        print(f"No such object: {name}", file=sys.stderr)
        return 1
    labels = dict(state["labels"])
    labels.setdefault("io.aw-gateway.gateway", "true")
    labels.setdefault("io.aw-gateway.user", user)
    labels.setdefault("io.aw-gateway.uid", uid)
    labels.setdefault("io.aw-gateway.target", "open-inspect")
    labels.setdefault("io.aw-gateway.container_id", name)
    print(json.dumps([{
        "Id": "fake-id",
        "Name": name,
        "State": {"Running": bool(state.get("running", True)), "Pid": 123},
        "Config": {"Labels": labels},
    }]))
    return 0


def ps():
    state = load_state()
    if not state:
        print("[]")
        return 0
    labels = dict(state["labels"])
    print(json.dumps([{
        "Names": [state["name"]],
        "Image": state.get("image") or "open-inspect/fake",
        "State": "running" if state.get("running", True) else "exited",
        "Labels": labels,
    }]))
    return 0


def exec_container(argv):
    log({"subcommand": "exec", "argv": argv})
    if any("aw-gateway-marker-list" in item or "aw-gateway-marker-sweep" in item for item in argv):
        return 0
    print("fake runtime executed command")
    return 0


def main():
    if len(sys.argv) < 2:
        return 2
    subcommand = sys.argv[1]
    argv = sys.argv[2:]
    if subcommand == "inspect":
        return inspect_container(argv[-1] if argv else "")
    if subcommand == "run":
        return parse_run(argv)
    if subcommand == "ps":
        return ps()
    if subcommand == "exec":
        return exec_container(argv)
    if subcommand == "stop":
        state = load_state()
        if state:
            state["running"] = False
            save_state(state)
        log({"subcommand": "stop", "argv": argv})
        return 0
    if subcommand == "rm":
        if state_path.exists():
            state_path.unlink()
        log({"subcommand": "rm", "argv": argv})
        return 0
    if subcommand == "unshare":
        log({"subcommand": "unshare", "argv": argv})
        return 0
    log({"subcommand": subcommand, "argv": argv})
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
PY
chmod +x "$fake_runtime"

cat >"$gateway_config" <<EOF
schema_version = "1"
default_target = "open-inspect"

[http]
enabled = true
listen = "127.0.0.1:$gateway_port"
enabled_actions = ["status", "targets", "run", "stop", "remove"]

[http.auth]
type = "bearer"
token = "$gateway_token"

[runtime]
type = "podman"
program = "$fake_runtime"

[logging]
level = "info"
directory = "$tmp_dir/logs"
console = true

[target_defaults.workspace]
path = "$tmp_dir/workspaces/{target}-{session_id}"
state_dir = ".aw-gateway"
cleanup = "never"

[target_defaults.container_agent]
enabled = false

[targets.open-inspect]
image = "open-inspect/sandbox-runtime:contract"
mode = "ephemeral"
ephemeral_name = "open-inspect-{session_id}"
stop_when_idle = true
remove_on_stop = true
container_user = "root"
container_home = "/root"
EOF

AW_FAKE_RUNTIME_STATE="$fake_state" \
AW_FAKE_RUNTIME_LOG="$fake_log" \
  "$gateway_bin" --config "$gateway_config" http >"$gateway_log" 2>&1 &
gateway_pid=$!
wait_http_ok "http://127.0.0.1:$gateway_port/api/v1/targets" "$gateway_token"

env \
  OI_SELF_HOSTED_ADDR="127.0.0.1:$control_port" \
  OI_SELF_HOSTED_DB="$database_path" \
  OI_SELF_HOSTED_MEDIA_ROOT="$media_root" \
  OI_SELF_HOSTED_CONTROL_URL="http://127.0.0.1:$control_port" \
  OI_SELF_HOSTED_SECRET_KEY="$(openssl rand -base64 32 2>/dev/null || printf '0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef')" \
  OI_SELF_HOSTED_SANDBOX_PROVIDER="aw-gateway" \
  OI_AW_GATEWAY_URL="http://127.0.0.1:$gateway_port" \
  OI_AW_GATEWAY_TARGET="open-inspect" \
  OI_AW_GATEWAY_TOKEN="$gateway_token" \
  OI_LOCAL_REPOS="$repo_provider:$repo_owner/$repo_name:$repo_branch" \
  cargo run --manifest-path "$control_manifest" >"$control_log" 2>&1 &
control_pid=$!
wait_http_ok "http://127.0.0.1:$control_port/health"

session_response="$(
  curl -fsS "http://127.0.0.1:$control_port/sessions" \
    -H "Content-Type: application/json" \
    -d "{
      \"repoProvider\": \"$repo_provider\",
      \"repoOwner\": \"$repo_owner\",
      \"repoName\": \"$repo_name\",
      \"userId\": \"$smoke_user_id\",
      \"title\": \"Local aw-gateway contract smoke\"
    }"
)"
session_id="$(printf '%s' "$session_response" | json_field sessionId)"

curl -fsS "http://127.0.0.1:$control_port/sessions/$session_id/prompt" \
  -H "Content-Type: application/json" \
  -d "{\"authorId\":\"$smoke_user_id\",\"content\":\"Exercise the aw-gateway adapter locally.\"}" >/dev/null

deadline=$((SECONDS + timeout_seconds))
while ((SECONDS < deadline)); do
  if [[ -f "$fake_log" ]] && grep -q 'sandbox_runtime.entrypoint' "$fake_log"; then
    if ! grep -q 'SANDBOX_AUTH_TOKEN=' "$fake_log"; then
      echo "fake runtime log did not include SANDBOX_AUTH_TOKEN" >&2
      exit 1
    fi
    if ! grep -q 'SESSION_CONFIG=' "$fake_log"; then
      echo "fake runtime log did not include SESSION_CONFIG" >&2
      exit 1
    fi
    echo "contract smoke passed"
    echo "created session: $session_id"
    echo "verified real aw-gateway HTTP POST /api/v1/run via fake runtime log"
    exit 0
  fi
  sleep 1
done

echo "timed out waiting for aw-gateway fake runtime exec" >&2
echo "control log tail:" >&2
tail -80 "$control_log" >&2 || true
echo "gateway log tail:" >&2
tail -80 "$gateway_log" >&2 || true
echo "fake runtime log:" >&2
cat "$fake_log" >&2 || true
exit 1
