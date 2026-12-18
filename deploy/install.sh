#!/usr/bin/env bash
set -euo pipefail
if [[ "$(id -u)" != 0 || $# != 1 ]]; then
  echo "Usage: sudo deploy/install.sh /absolute/dedicated/workspace" >&2
  exit 1
fi
cd "$(dirname "$0")/.."
sha256sum -c SHA256SUMS
version="$(sed -n 's/^version=//p' manifest)"
[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]
[[ "$(sed -n 's/^architecture=//p' manifest)" == "$(uname -m)" ]]
workspace="$1"
[[ "$workspace" == /* && "$workspace" != *$'\n'* && "$workspace" != *'"'* && "$workspace" != *'\'* ]]
command -v tmux >/dev/null
getent group superjar-terminal-ipc >/dev/null || groupadd --system superjar-terminal-ipc
getent group superjar-terminal-owner-ipc >/dev/null || groupadd --system superjar-terminal-owner-ipc
id superjar-terminal >/dev/null 2>&1 || useradd --system --user-group --no-create-home --shell /usr/sbin/nologin superjar-terminal
id superjar-dot >/dev/null 2>&1 || useradd --create-home --user-group --shell /bin/bash superjar-dot
if [[ ! -d "$workspace" ]]; then
  install -d -o superjar-dot -g superjar-dot -m 0700 "$workspace"
fi
runuser -u superjar-dot -- test -w "$workspace"
install -d -m 0755 /opt/superjar-terminal/releases
destination="/opt/superjar-terminal/releases/$version"
if [[ -e "$destination" ]]; then
  echo "Version already installed; use a new version or select the existing release." >&2
  exit 1
fi
staged=$(mktemp -d /opt/superjar-terminal/releases/.stage.XXXXXX)
chmod 0755 "$staged"
install -m 0755 bin/terminal-server bin/terminal-worker "$staged/"
mv -T "$staged" "$destination"
install -d -o root -g superjar-terminal -m 0750 /etc/superjar-terminal
install -d -o superjar-terminal -g superjar-terminal -m 0700 /var/lib/superjar-terminal
if [[ ! -e /etc/superjar-terminal/config.toml ]]; then
  sed "s/^worker_uid = .*/worker_uid = $(id -u superjar-dot)/" deploy/config.example.toml > /etc/superjar-terminal/config.toml
  chown root:superjar-terminal /etc/superjar-terminal/config.toml
  chmod 0640 /etc/superjar-terminal/config.toml
fi
if [[ ! -e /etc/superjar-terminal/worker.env ]]; then
  printf 'WORKSPACE="%s"\nSERVER_UID=%s\n' "$workspace" "$(id -u superjar-terminal)" > /etc/superjar-terminal/worker.env
  chmod 0600 /etc/superjar-terminal/worker.env
fi
install -m 0644 deploy/systemd/*.service /etc/systemd/system/
next="/opt/superjar-terminal/.current-next-$$"
ln -s "$destination" "$next"
mv -Tf "$next" /opt/superjar-terminal/current
systemctl daemon-reload
echo "Release staged. Review configuration, enroll principals, and start services per DEPLOYMENT.md."
