#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
version="$(sed -n 's/^version = "\(.*\)".*/\1/p' Cargo.toml | head -1)"
arch="$(uname -m)"
bundle="release/superjar-terminal-$version-$arch"
npm --prefix web ci
npm --prefix web run build
cargo build --release --locked --workspace
mkdir -p "$bundle/bin" "$bundle/deploy/systemd" "$bundle/docs" "$bundle/locks"
install -m 755 target/release/terminal-server target/release/terminal-worker "$bundle/bin/"
install -m 755 deploy/install.sh "$bundle/deploy/"
install -m 644 deploy/config.example.toml "$bundle/deploy/"
install -m 644 deploy/systemd/*.service "$bundle/deploy/systemd/"
install -m 644 docs/*.md "$bundle/docs/"
install -m 644 README.md "$bundle/"
install -m 644 Cargo.lock web/package-lock.json "$bundle/locks/"
printf 'version=%s\narchitecture=%s\nrust=%s\n' "$version" "$arch" "$(rustc --version)" > "$bundle/manifest"
(cd "$bundle" && sha256sum bin/* deploy/*.sh deploy/*.toml deploy/systemd/*.service docs/*.md locks/* README.md manifest > SHA256SUMS)
tar -czf "$bundle.tar.gz" -C release "$(basename "$bundle")"
sha256sum "$bundle.tar.gz" | tee "$bundle.tar.gz.sha256"
