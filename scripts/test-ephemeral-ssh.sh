#!/usr/bin/env bash
set -euo pipefail

for tool in pgrep ssh ssh-add ssh-agent ssh-keygen ssh-keyscan sshd python3; do
  command -v "$tool" >/dev/null || {
    echo "Required SSH integration tool is missing: $tool" >&2
    exit 1
  }
done
sshd_bin="$(command -v sshd)"

test_root="$(mktemp -d "${TMPDIR:-/tmp}/muxt-ssh-integration.XXXXXX")"
# SFTP traversal rejects symlink ancestors, including macOS's /var alias.
test_root="$(cd -- "$test_root" && pwd -P)"
known_hosts="$test_root/known_hosts"
client_key="$test_root/client_key"
authorized_keys="$test_root/authorized_keys"
askpass_log="$test_root/askpass.log"
server_pids=()
test_agent_pid=""

cleanup() {
  for pid in "${server_pids[@]:-}"; do
    kill_descendants "$pid"
    kill "$pid" 2>/dev/null || true
    wait "$pid" 2>/dev/null || true
  done
  if [[ -n "$test_agent_pid" ]]; then
    SSH_AGENT_PID="$test_agent_pid" ssh-agent -k >/dev/null 2>&1 || true
  fi
  rm -rf "$test_root"
}
trap cleanup EXIT

free_port() {
  python3 - <<'PY'
import socket
with socket.socket() as listener:
    listener.bind(("127.0.0.1", 0))
    print(listener.getsockname()[1])
PY
}

write_server_config() {
  local name="$1"
  local port="$2"
  local host_key="$test_root/$name-host-key"
  local config="$test_root/$name-sshd_config"
  [[ -f "$host_key" ]] || ssh-keygen -q -t ed25519 -N '' -f "$host_key"
  {
    echo "Port $port"
    echo "ListenAddress 127.0.0.1"
    echo "HostKey $host_key"
    echo "PidFile $test_root/$name.pid"
    echo "AuthorizedKeysFile $authorized_keys"
    echo "PubkeyAuthentication yes"
    echo "PasswordAuthentication yes"
    echo "KbdInteractiveAuthentication no"
    echo "UsePAM no"
    echo "StrictModes no"
    echo "AllowTcpForwarding yes"
    echo "AllowUsers $(id -un)"
    echo "LogLevel VERBOSE"
    echo "Subsystem sftp internal-sftp"
  } >"$config"
}

start_server() {
  local name="$1"
  local config="$test_root/$name-sshd_config"
  "$sshd_bin" -t -f "$config"
  "$sshd_bin" -D -e -f "$config" >"$test_root/$name.log" 2>&1 &
  local pid=$!
  server_pids+=("$pid")
  for _ in $(seq 1 100); do
    kill -0 "$pid" 2>/dev/null || {
      cat "$test_root/$name.log" >&2
      return 1
    }
    ssh-keyscan -T 1 -p "$(awk '/^Port / { print $2 }' "$config")" 127.0.0.1 \
      >/dev/null 2>&1 && return 0
    sleep 0.05
  done
  echo "Timed out waiting for ephemeral SSH server: $name" >&2
  return 1
}

stop_server() {
  local name="$1"
  local pid_file="$test_root/$name.pid"
  if [[ -f "$pid_file" ]]; then
    local pid
    pid="$(<"$pid_file")"
    kill_descendants "$pid"
    kill "$pid" 2>/dev/null || true
    wait "$pid" 2>/dev/null || true
  fi
}

kill_descendants() {
  local parent="$1"
  local child
  while read -r child; do
    [[ -n "$child" ]] || continue
    kill_descendants "$child"
    kill "$child" 2>/dev/null || true
  done < <(pgrep -P "$parent" 2>/dev/null || true)
}

ssh-keygen -q -t ed25519 -N '' -f "$client_key"
cp "$client_key.pub" "$authorized_keys"
touch "$known_hosts"

jump_port="$(free_port)"
target_port="$(free_port)"
write_server_config jump "$jump_port"
write_server_config target "$target_port"
start_server jump
start_server target

ssh_config="$test_root/ssh_config"
{
  echo "Host jump"
  echo "  HostName 127.0.0.1"
  echo "  Port $jump_port"
  echo "  User $(id -un)"
  echo "  IdentityFile $client_key"
  echo "Host target"
  echo "  HostName 127.0.0.1"
  echo "  Port $target_port"
  echo "  User $(id -un)"
  echo "  IdentityFile $client_key"
  echo "  ProxyJump jump"
  echo "Host *"
  echo "  UserKnownHostsFile $known_hosts"
  echo "  StrictHostKeyChecking accept-new"
  echo "  BatchMode yes"
  echo "  ConnectTimeout 8"
} >"$ssh_config"

key_result="$(ssh -F "$ssh_config" -o ProxyJump=none target printf muxt-key-auth)"
[[ "$key_result" == "muxt-key-auth" ]]

eval "$(ssh-agent -s)" >/dev/null
test_agent_pid="$SSH_AGENT_PID"
ssh-add "$client_key" >/dev/null
# Use a separate configuration so the file-based identity cannot mask agent failures.
agent_result="$(ssh -F none -o BatchMode=yes -o IdentityFile=none -o StrictHostKeyChecking=yes \
  -o "UserKnownHostsFile=$known_hosts" -p "$target_port" 127.0.0.1 printf muxt-agent-auth)"
[[ "$agent_result" == "muxt-agent-auth" ]]

proxy_result="$(ssh -F "$ssh_config" target printf muxt-proxy-jump)"
[[ "$proxy_result" == "muxt-proxy-jump" ]]

MUXT_TEST_SSH_CONFIG="$ssh_config" cargo test -p muxt --locked native_sftp_over_ephemeral_ssh -- --ignored
mkdir "$test_root/transfers"
MUXT_TEST_SSH_CONFIG="$ssh_config" MUXT_TEST_SFTP_ROOT="$test_root/transfers" \
  cargo test -p muxt --locked native_sftp_cross_platform_transfers_over_ssh -- --ignored

askpass="$test_root/askpass.sh"
{
  echo '#!/usr/bin/env bash'
  echo "echo prompted >>'$askpass_log'"
  echo "printf '%s\\n' invalid-password"
} >"$askpass"
chmod 700 "$askpass"
set +e
DISPLAY=muxt SSH_ASKPASS_REQUIRE=force SSH_ASKPASS="$askpass" \
  ssh -F "$ssh_config" -o ProxyJump=none -o BatchMode=no \
  -o PubkeyAuthentication=no -o PreferredAuthentications=password \
  -o NumberOfPasswordPrompts=1 target true \
  >"$test_root/password.stdout" 2>"$test_root/password.stderr"
password_status=$?
set -e
[[ $password_status -ne 0 ]]
[[ -s "$askpass_log" ]]
grep -qi "permission denied" "$test_root/password.stderr"

# Wait for proof of an established session. A failed connection must not
# count as a successful disconnect test on a busy runner.
ssh -F "$ssh_config" -o ProxyJump=none target 'echo ready && exec sleep 30' \
  >"$test_root/disconnect.stdout" &
disconnect_client=$!
for _ in $(seq 1 200); do
  grep -qx ready "$test_root/disconnect.stdout" && break
  kill -0 "$disconnect_client" 2>/dev/null || break
  sleep 0.05
done
grep -qx ready "$test_root/disconnect.stdout"
stop_server target
set +e
wait "$disconnect_client"
disconnect_status=$?
set -e
[[ $disconnect_status -ne 0 ]]

rm -f "$test_root/target-host-key" "$test_root/target-host-key.pub"
write_server_config target "$target_port"
start_server target
set +e
ssh -F "$ssh_config" -o ProxyJump=none -o StrictHostKeyChecking=yes target true \
  >"$test_root/host-change.stdout" 2>"$test_root/host-change.stderr"
host_change_status=$?
set -e
[[ $host_change_status -ne 0 ]]
grep -Eqi "host key verification failed|remote host identification has changed" \
  "$test_root/host-change.stderr"

ssh-keygen -q -R "[127.0.0.1]:$target_port" -f "$known_hosts"
reconnect_result="$(ssh -F "$ssh_config" -o ProxyJump=none target printf muxt-reconnected)"
[[ "$reconnect_result" == "muxt-reconnected" ]]

stop_server target
set +e
ssh -F "$ssh_config" -o ProxyJump=none target true >/dev/null 2>&1
shutdown_status=$?
set -e
[[ $shutdown_status -ne 0 ]]

echo "Ephemeral SSH integration scenarios passed."
