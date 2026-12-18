# SuperJar Connector

SuperJar Connector is the bridge between **ChatGPT Dots** (personal AI assistants from OpenAI) and **SuperJar devices** that run edge AI agents. It gives an authorized Dot a browser terminal on a device so it can work with projects, tools, and agents where they already run.

## Why it exists

- **Work on the device, not a copy.** A Dot can inspect a project, run builds and tests, or check a local agent from the device's own Linux environment.
- **Keep long jobs running.** A build, test, or agent process running inside tmux can keep going after the browser disconnects. Reopen the terminal and attach to the same session when you need it again.
- **Keep device access under your control.** Enroll Dot separately from the owner. The Dot profile runs under a restricted Linux account, and the owner can revoke access.

**ChatGPT Dot → SuperJar Connector → SuperJar device → local projects and edge AI agents**

## Getting connected

1. [Deploy the connector](docs/DEPLOYMENT.md) on an authorized Linux device and put it behind an authenticated HTTPS route.
2. Enroll the owner and Dot separately. Give Dot's Linux account access only to the workspace and tools it needs. Keep enrollment credentials out of chat and source control.
3. Open the connector in the authorized browser, start or attach to a session, and run `hostname` to confirm you're on the intended device. Use **Detach** to leave a running job in place.

**Current scope:** The connector provides browser-based terminal access to a configured device. A Dot interacts with edge agents through tools available in that terminal. This isn't a native ChatGPT connector, automatic device discovery, or a fleet-wide agent API. Terminal input and output can travel to the browser; keeping workloads on the device doesn't make every interaction offline.

## Vision: many edge agents, one shared project

**Today:** `superjar01` is the one connected device. A ChatGPT Dot can open an authorized browser terminal and work with tools and edge AI agents on that device.

**Future:** Connect many SuperJar devices, each running its own edge AI agents, so they can split up large projects and share results. For example, one device could prepare data, another could run inference, and a third could verify the output. A ChatGPT Dot could help coordinate that work while the agents run on the devices.

Fleet enrollment, cross-device task coordination, and result sharing are roadmap goals, not features of the current release.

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
