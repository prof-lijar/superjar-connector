# SuperJar Connector

An authenticated web terminal for resuming tmux sessions on a Linux host. The Rust gateway handles browser access; a separate worker attaches to the terminal.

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

On the current Pi workspace, a verified Node.js toolchain was downloaded to `.local/node/`. If the system has no global Node.js installation, add it to your build terminal's path.

```sh
export PATH="$PWD/.local/node/bin:$PATH"
```

The browser assets are embedded into the native server binary. The integration test uses a temporary workspace, an independent tmux socket, and a loopback listener.

### Create the release package

```sh
./deploy/package.sh
```

The script builds the frontend and optimized native binaries using the dependency lockfiles, then packages the binaries, service definitions, config template, documentation, checksums and manifest.

The existing native ARM64 package is [superjar-terminal-0.2.0-aarch64.tar.gz](release/superjar-terminal-0.2.0-aarch64.tar.gz). Verify it from the repository directory.

```sh
sha256sum -c release/superjar-terminal-0.2.0-aarch64.tar.gz.sha256
```

The staging helper uses the extracted bundle under `release/superjar-terminal-0.2.0-aarch64/`. If that directory is absent, extract the verified archive.

```sh
tar -xzf release/superjar-terminal-0.2.0-aarch64.tar.gz -C release
```


## Documentation

- [Deployment](docs/DEPLOYMENT.md)
- [Operations](docs/RUNBOOK.md)
- [Security](docs/SECURITY.md)
- [Protocol](docs/PROTOCOL.md)
