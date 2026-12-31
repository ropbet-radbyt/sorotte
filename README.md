# Sorotte

`sorotte` is a Rust implementation of Syncplay with:

- `sorotte-gui`: desktop client for watching together with `mpv`
- `sorotte-web`: [browser client and hosted or local WebSocket gateway](docs/WEB.md)
- `sorotte-cli`: headless client for `mpv` automation and terminal workflows
- `sorotte-server`: Syncplay-compatible server with persistence, TLS, MOTD, Docker, and release packaging support

The desktop clients target `mpv` 0.42.0 or newer. The experimental browser client uses the browser's own video player.

## Quick Start

Build the workspace from source:

```powershell
cargo build --release
```

Run the GUI client:

```powershell
cargo run --release -p sorotte-gui --bin sorotte-gui
```

Run a local server:

```powershell
cargo run --release -p sorotte-server -- --port 8999
```

Run the CLI client with a managed `mpv` process:

```powershell
$env:SOROTTE_CLIENT_MPV_MANAGED_LAUNCH = "1"
$env:SOROTTE_CLIENT_HOST = "127.0.0.1"
$env:SOROTTE_CLIENT_PORT = "8999"
$env:SOROTTE_CLIENT_NAME = "alice"
$env:SOROTTE_CLIENT_ROOM = "demo"
cargo run --release -p sorotte-cli -- --no-gui
```

## Documentation

- [Experimental room casting](docs/CASTING.md) covers built-in window sharing on Windows and the web, direct viewing from the participant list and the attached mpv display.
- [Install Guide](docs/INSTALL.md): prerequisites, source builds, release builds, and first runs
- [Client Guide](docs/CLIENT.md): GUI and CLI workflows for `mpv`
- [Stream Synchronization Guide](docs/STREAM_SYNCHRONIZATION.md): buffering safety, quality/cache controls, transport telemetry, recovery policy status, and the startup barrier protocol
- [Server Guide](docs/SERVER_RELEASE.md): server operation, Docker, release verification, packaging, and publishing
- [Migration Guide](docs/MIGRATE_TO_SOROTTE.md): manual migration from old Syncplay-named paths and packages
- [Development Guide](docs/DEVELOPMENT.md): workspace layout, test matrix, compatibility workflow, and contribution rules
- [Architecture Context](CONTEXT.md): domain vocabulary, authority boundaries, participant-status invariants, and ADR index
- [Repository Guidelines](AGENTS.md): short contributor and agent-facing repo rules

## Supported Today

- Rust GUI client with saved configuration, a room browser with capability-gated per-member playback status, chat, [intent-preserving readiness and server-coordinated starts](docs/READINESS.md), playlists, controlled rooms, public-server browsing, update checks, media search, drag/drop ingest, and GUI-owned `mpv` startup.
- Rust CLI client with Sorotte startup/config persistence, stored settings, local commands, shared playlist actions, reconnect behavior, and managed or explicit-IPC `mpv` integration.
- Typed stream quality/cache configuration, bounded generation-aware recovery, observation-backed `mpv` command completion, and an additive client/server playback barrier protocol.
- Rust server with Python-compatible protocol behavior, room/state/chat/playlist fanout, controlled rooms, persistent/permanent rooms, password/salt handling, MOTD templates, TLS, IPv4/IPv6 listeners, and strict release verification.
- Docker image support for the server, including `/data` and `/tls` volumes.

## Current Limits

- `mpv` 0.42.0 or newer is the supported player backend. Older mpv releases are unsupported; `mpv.net`, MPC-HC, MPC-BE, VLC, MPlayer, IINA, and Memento are not implemented as first-class Rust adapters.
- Source builds are the primary install path for the client applications. The server has local packaging scripts and a container publishing workflow.
- Real-player smoke tests depend on local `mpv` and media files, so they are not part of the default `cargo test --workspace` run.
- Quality changes remain user-controlled, scheduled future starts are not implemented, and strong live-stream synchronization still requires a shared program-time origin; see the [stream synchronization guide](docs/STREAM_SYNCHRONIZATION.md).

## Repository Layout

- `crates/sorotte-gui`: desktop GUI client
- `crates/sorotte-web`: browser UI, WebAssembly playback adapter and web gateway
- `crates/sorotte-cli`: headless client binary
- `crates/sorotte-server`: server library and executable
- `crates/sorotte-client-core`: shared client session/runtime logic
- `crates/sorotte-client-app`: shared client app compatibility and settings logic
- `crates/sorotte-player-api`: player abstraction
- `crates/sorotte-player-mpv`: `mpv` JSON IPC adapter
- `crates/sorotte-protocol`: typed Syncplay protocol models
- `crates/sorotte-compat`: Python Syncplay compatibility and interop test support
- `crates/sorotte-sim`: deterministic simulation helpers
- `fixtures/`: protocol, scenario, and TLS fixtures
- `scripts/`: verification, packaging, GUI smoke, and local utility scripts

## Useful Commands

Run standard checks:

```powershell
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

Run GUI semantic smoke coverage:

```powershell
powershell -ExecutionPolicy Bypass -File scripts/gui-semantic-suite.ps1 -Json
```

For local Windows UI Automation iteration without desktop-wide mouse, keyboard,
or cursor injection:

```powershell
powershell -ExecutionPolicy Bypass -File scripts/gui-native-smoke.ps1 -Json -TimeoutMs 80000 -InputMode UiaOnly
```

This fixed UIA-only inventory is explicitly non-authoritative and may still
display or foreground Sorotte. Run the complete physical native GUI contract
only on an isolated interactive desktop:

```powershell
powershell -ExecutionPolicy Bypass -File scripts/gui-native-smoke.ps1 -Json -TimeoutMs 80000 -InputMode StrictPhysical
```

The wrapper performs the locked native-smoke build, treats every implemented
scenario as required by default, and preserves a verification bundle under
`target/verification/gui-native-smoke/`. Menu coverage is bound to stable
UIA/AccessKit identities and exact structured outcomes; live failures also
retain a screenshot and credential-redacted accessibility tree.

Run the strict server release gate:

```powershell
python -m pip install -r requirements/legacy-python-interop.txt
powershell -ExecutionPolicy Bypass -File scripts/server-release-verify.ps1
```

Package the server binary:

```powershell
powershell -ExecutionPolicy Bypass -File scripts/package-server-release.ps1
```

Build and run the server container:

```powershell
docker build -f Dockerfile.server -t sorotte-server:local .
docker run --rm -p 8999:8999/tcp sorotte-server:local
```

## License

Apache-2.0. See [LICENSE](LICENSE).
