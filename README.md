# SuperJar Connector

An authenticated web terminal for resuming tmux sessions on a Linux host. The Rust gateway handles browser access; a separate worker attaches to the terminal.

## How it fits together

```mermaid
flowchart LR
    B["Browser terminal"]
    G["Rust gateway<br/>Login, sessions, and browser access"]
    W["Local worker<br/>Runs under the configured Linux account"]
    T["tmux session<br/>Shell and long-running commands"]

    B <-->|"HTTPS + WebSocket"| G
    G <-->|"Unix socket"| W
    W <-->|"PTY: keyboard input and terminal output"| T
```

- **Browser → gateway:** The browser signs in and opens a WebSocket to send keystrokes and receive terminal output.
- **Gateway → worker:** The gateway checks session permissions and forwards terminal traffic through a local Unix socket.
- **Worker → tmux:** The worker attaches to tmux under the configured Linux account. Closing the browser disconnects the view, not the running command.

### What happens when you reconnect?

```mermaid
sequenceDiagram
    participant B as Browser
    participant G as Gateway
    participant T as Worker and tmux

    B->>G: Create or select a session
    B->>G: Attach with short-lived proof
    G->>T: Attach to the session
    B--xG: Browser closes or connection drops
    Note over T: tmux and its commands keep running
    B->>G: Reopen and attach again
    G->>T: Reattach to the same session
```

## Build and release

Build on Linux with the pinned Rust toolchain, Node.js 22, npm, a C compiler, and tmux.

```sh
npm --prefix web ci
npm --prefix web run build
cargo build --locked --workspace
cargo test --locked --workspace
cargo fmt --all --check
cargo clippy --locked --workspace --all-targets -- -D warnings
python3 tests/integration.py
```

The browser assets are embedded into the native server binary. The integration test uses a temporary workspace, an independent tmux socket, and a loopback listener.

### Create the release package

```sh
./deploy/package.sh
```

The script builds the frontend and optimized native binaries using the dependency lockfiles, then packages the binaries, service definitions, config template, documentation, checksums and manifest.

The generated archive and its checksum are written to `release/`. They are build outputs, not committed files.

## Documentation

- [Deployment](docs/DEPLOYMENT.md)
- [Operations](docs/RUNBOOK.md)
- [Security](docs/SECURITY.md)
- [Protocol](docs/PROTOCOL.md)
