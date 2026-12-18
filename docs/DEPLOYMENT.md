# Deployment

## Prerequisites

Use an approved isolated test workspace first. Raspberry Pi OS / Debian ARM64, tmux, Linux PTYs, systemd, and a private transport route are required. Build with Node.js 22, the pinned Rust toolchain, and a C compiler. The browser client is embedded and Node is only used at build time.

```sh
./deploy/package.sh
```

Verify the archive checksum via a trusted channel, extract the bundle, then run its installer as the operator:

```sh
sudo ./deploy/install.sh /home/superjar-dot/workspace
sudoedit /etc/superjar-terminal/config.toml
sudoedit /etc/superjar-terminal/worker.env
```

The installer stages a versioned release, creates dedicated service and execution users if absent, installs unit files, and retains existing config. Confirm account and workspace ownership, ensure Dot's shell has no sudo, Docker, or unrelated credentials, and check the configured origin and loopback port. The web service owns the authentication database. The worker's tmux socket is private to the execution account. Peer credentials are checked on every local IPC connection.

Enroll an owner and Dot independently using the local administrative recovery path. Keep the one-time displayed keys in an approved credential store. Keys default to seven days and can be renewed by local rotation.

```sh
sudo -u superjar-terminal /opt/superjar-terminal/current/terminal-server enroll --name Owner --role owner
sudo -u superjar-terminal /opt/superjar-terminal/current/terminal-server enroll --name Dot --role dot
sudo systemctl enable --now superjar-terminal-worker.service superjar-terminal.service
curl --fail http://127.0.0.1:8080/healthz
```


Keep the origin bound to loopback. Use an authenticated HTTPS route that supports WebSockets and set the configured origin to your own deployed HTTPS URL.
