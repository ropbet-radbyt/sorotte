# Client Guide

For the experimental browser client, see the [Sorotte Web preview](WEB.md).

The two native clients are

- `sorotte-gui`: desktop client for normal interactive use
- `sorotte-cli`: headless client for terminal, script, and automation workflows

Both clients currently target `mpv` 0.42.0 or newer. Older mpv releases are outside the supported compatibility floor.

## GUI Workflow

Start the GUI:

```powershell
cargo run --release -p sorotte-gui --bin sorotte-gui
```

Use the configuration window to set:

- server host and port
- username
- room
- optional server password
- `mpv` path and per-player arguments
- playback, readiness, playlist, chat, OSD, language, and trusted-domain settings
- storage location for `sorotte.ini` and colocated GUI data

After connecting, the main window supports room/user/file browsing, chat, readiness, shared playlists, media open/import, controlled rooms, public-server browsing, media search, drag/drop ingest, and runtime-backed connect/disconnect flows. In capable rooms, the room browser also separates authoritative room intent from each participant's advisory player phase, timestamp, strictly correlated server-derived offset, buffer headroom, and report freshness; legacy, unavailable, disconnected, waiting-for-first-report, delayed, and stale states remain visibly distinct.

Readiness-capable Sorotte rooms keep the user's Ready/Not Ready intent separate from loading, buffering, seeking, and recovery. Player Play/Pause gestures count as deliberate readiness changes, while automatic player corrections do not. See [Readiness and automatic start](READINESS.md) for the full behavior and CLI commands.

On startup the saved host and port take priority over the last highlighted entry in the public server list. A saved connection can still open automatically if that entry changed. Editing the connection before startup completes leaves the new values alone.

### Synchronization presets

Open **Overview** or **Playback & Search** in settings to choose a synchronization preset:

- **Standard** keeps immediate starts and independent buffering, matching the application defaults.
- **Watch together** waits for every required participant to be ready and able to play, asks the controller after a 30-second preparation timeout, and requests coordinated buffering pauses of up to 30 seconds.

Selecting a preset edits the draft. Use **Save** to keep it for the next connection; **Discard** restores the saved settings. The label is derived from the seven coordinated-start and room-buffering values, so editing one can show **Custom**. Invalid values in those controls also show Custom and can be repaired by applying a preset again. Cache sizes, quality, recovery, readiness preferences, connection details, and credentials keep their existing values.

Coordinated starts require a supporting server. Coordinated buffering requires a controlled room and its authenticated controller; selecting Watch together does not create a controlled room or grant control. See [Stream Synchronization](STREAM_SYNCHRONIZATION.md#synchronization-presets) for the exact settings and compatibility behavior.

## Configuration Storage

Sorotte uses `sorotte.ini` in the install folder as a locator to find the storage root for `sorotte.ini` and appdata-style GUI files. On first startup, Sorotte creates this locator if it is missing and points it at the platform Sorotte folder:

| Platform | Default config file |
| --- | --- |
| Windows | `%APPDATA%\Sorotte\sorotte.ini` |
| Linux/BSD | `${XDG_CONFIG_HOME:-$HOME/.config}/sorotte/sorotte.ini` |
| macOS | `$HOME/Library/Application Support/Sorotte/sorotte.ini` |

If install-folder `sorotte.ini` already exists, Sorotte leaves it untouched at startup. The effective storage root is also used for GUI state `.ini` files, cache files, Plex/media-search cache, stream-helper tools, and update staging. Precedence is:

1. CLI `--config-path <file>` or `--config-root <dir>`
2. `SOROTTE_CLIENT_CONFIG_PATH=<file>`
3. `SOROTTE_CLIENT_CONFIG_ROOT=<dir>`
4. install-folder `sorotte.ini`
5. legacy GUI-saved custom root pointer in the platform default Sorotte folder
6. platform default appdata root

In the install-folder locator, a nonempty `configRoot` in `[settings]` takes precedence over legacy root entries outside that section. Older files with only a legacy entry still work.

`SOROTTE_CLIENT_CONFIG_PATH` is a full-file override and points directly at `sorotte.ini` or another config file. `SOROTTE_CLIENT_CONFIG_ROOT` is a folder override and Sorotte uses `<dir>\sorotte.ini`.

In the GUI, open `Interface & System` -> `Storage Location`. `Browse` selects a root and leaves the normal `Save` button available; saving writes the current configuration into the selected root, updates install-folder `sorotte.ini`, copies known Sorotte state/cache/tool files from the old root on a best-effort basis, and leaves the old folder untouched. `Use Default` selects the platform default root and saving writes that root into install-folder `sorotte.ini`. Persistent GUI changes are disabled while a CLI or environment override is active, because that external override wins on the next launch.

When the selected storage root is the install folder itself, install-folder `sorotte.ini` is both the locator and the normal settings file. Sorotte writes `configRoot = .` into its `[settings]` section instead of an absolute path, so the install folder can be moved as a portable bundle while preserving the rest of the settings. If the selected root is inside the install folder, Sorotte writes a relative path such as `configRoot = data` or `configRoot = config\settings`, keeping files like `MainWindow.ini` out of the install root while preserving portability.

## Client TLS Policy And Deadlines

Set the connection policy in `sorotte.ini`:

```ini
[server_data]
tlsPolicy = RequireTls
```

Accepted values are `RequireTls`, `PreferTls`, and `Plaintext`. `RequireTls` rejects a declined, malformed, interrupted, or certificate-invalid STARTTLS upgrade before sending the client Hello or credentials. `PreferTls` allows an explicit plaintext fallback and displays a security warning. `Plaintext` skips STARTTLS. When `tlsPolicy` is absent, saved server or controlled-room credentials default to `RequireTls`; connections without credentials default to `PreferTls`. The CLI environment override is `SOROTTE_CLIENT_TLS_POLICY` with the same values.

TLS connections validate the server certificate against the client's built-in certificate roots. The GUI offers no certificate exception prompt. The `Trusted Domains` settings control automatic switching to media URLs; they do not change TLS certificate verification.

The CLI accepts these positive, seconds-based deadline overrides (decimal values are allowed):

- `SOROTTE_CLIENT_CONNECT_TIMEOUT_SECONDS` (default `8`): TCP connect
- `SOROTTE_CLIENT_STARTTLS_TIMEOUT_SECONDS` (default `8`): STARTTLS response
- `SOROTTE_CLIENT_TLS_HANDSHAKE_TIMEOUT_SECONDS` (default `8`): TLS handshake
- `SOROTTE_CLIENT_INITIAL_HELLO_TIMEOUT_SECONDS` (default `10`): client Hello/startup writes and the server's initial Hello response

Each deadline failure enters the normal reconnect policy; after retries are exhausted, the final phase error is returned.

## mpv Setup

The GUI and CLI can use a discovered `mpv` binary at version 0.42.0 or newer, a configured player path, or an explicit path supplied by environment/config.

Recommended Windows layout for local development:

```text
mpv\mpv.exe
sorotte\
```

You can also set the path directly in the GUI or with CLI environment variables:

```powershell
$env:SOROTTE_CLIENT_MPV_MANAGED_BIN = "C:\path\to\mpv.exe"
```

### Track defaults and titles

The desktop app starts managed mpv with a preference for Japanese audio, English as a fallback and English subtitles. For YouTube it prefers English audio when available. Use the player’s extra arguments to override these defaults, for example `--alang=fr,en` and `--slang=fr` or `--sid=no`. An explicit audio language or track ID also takes priority on YouTube. An independently launched mpv keeps its own defaults.

Sorotte shows the active player’s title when available, including embedded tags and titles resolved by the YouTube extractor. Plex playlist entries prefer their supplied title over the filename. These labels leave the shared playlist and file matching unchanged.

## CLI Managed mpv

Managed mode starts `mpv`, creates or uses a JSON IPC endpoint, attaches to it, and then joins the Sorotte or Syncplay-compatible server.

```powershell
$env:SOROTTE_CLIENT_MPV_MANAGED_LAUNCH = "1"
$env:SOROTTE_CLIENT_MPV_MANAGED_BIN = "C:\path\to\mpv.exe"
$env:SOROTTE_CLIENT_MPV_MANAGED_MEDIA = "C:\media\clip.mkv"
$env:SOROTTE_CLIENT_HOST = "127.0.0.1"
$env:SOROTTE_CLIENT_PORT = "8999"
$env:SOROTTE_CLIENT_NAME = "alice"
$env:SOROTTE_CLIENT_ROOM = "demo"
.\target\release\sorotte-cli.exe --no-gui
```

Useful managed-mode variables:

- `SOROTTE_CLIENT_MPV_MANAGED_BIN`: `mpv` binary path
- `SOROTTE_CLIENT_MPV_MANAGED_MEDIA`: optional media file to preload
- `SOROTTE_CLIENT_MPV_MANAGED_IPC_PATH`: optional IPC socket or pipe path
- `SOROTTE_CLIENT_MPV_MANAGED_CONNECT_TIMEOUT_MS`: IPC startup timeout
- `SOROTTE_CLIENT_MPV_MANAGED_CONNECT_POLL_INTERVAL_MS`: IPC polling interval

## CLI Explicit mpv IPC

When attaching to an existing mpv instance, the CLI applies a player argument such as `--profile=screening,subtitles` one profile at a time, in the order listed.

Start `mpv` yourself with JSON IPC enabled:

```powershell
& "C:\path\to\mpv.exe" `
  --pause `
  --force-window=no `
  --idle=yes `
  --input-ipc-server="\\.\pipe\sorotte-mpv" `
  "C:\media\clip.mkv"
```

Attach the CLI:

```powershell
$env:SOROTTE_CLIENT_MPV_IPC_PATH = "\\.\pipe\sorotte-mpv"
.\target\release\sorotte-cli.exe --no-gui -a 127.0.0.1:8999 -n alice -r demo
```

`SOROTTE_MPV_IPC_PATH` is also accepted as a fallback for compatibility.

## CLI Arguments

Common startup options:

```powershell
.\target\release\sorotte-cli.exe `
  --no-gui `
  -a 127.0.0.1:8999 `
  -n alice `
  -r demo `
  "C:\media\clip.mkv" `
  -- --start=12 --pause
```

Useful options:

- `-a, --host <hostname[:port]>`
- `-n, --name <username>`
- `-r, --room [room]`
- `-p, --password [password]`
- `--player-path <path>`
- `--load-playlist-from-file <path>` loads nonempty rows from a text or M3U playlist. M3U comments and metadata are skipped. Empty lists and HLS streaming manifests leave the existing room queue and selection alone.
- `--language <language>`
- `--config-path <file>`
- `--config-root <dir>`
- `--clear-gui-data`
- `--no-store`
- `-v, --version`
- `-h, --help`

Explicit-IPC mode applies a practical subset of startup player options directly to the attached `mpv` instance, including pause, start position, speed, volume, mute, subtitle visibility, fullscreen/window flags, and generic `--name=value` / `--profile` attach commands.

If a filename such as `episode.mkv` is missing from the current directory, the CLI checks configured media folders in order. Within each folder it checks the top level first. A recursive search prefers an exact spelling and then the shortest directory depth. If several copies tie, the CLI warns and leaves the filename unresolved. Supply a path to choose the episode.

## Plex watch history for renamed files

When you play a local file with Plex watch sync enabled, Sorotte tries the path and filename first. If those fail, it asks your selected Plex server for files with the same byte count. This works with Shoko Relay virtual libraries even when Plex sees a name like `S01E10 [17251].mkv`. You do not need a Shoko account or a separate connection to Shoko.

For this match, exactly one Plex file must have that size and its duration must be within one second of the local file. If matches conflict or the lookup is incomplete, Sorotte skips the watch update. You can choose the episode directly in the Plex picker to identify it by its Plex item ID. If no file has that size or local measurements are unavailable, the existing title search still applies.

## Streaming, Buffering, and Recovery

Stream Support checks yt-dlp and Deno in the background before opening an extractor page URL. The GUI remains usable while helpers are checked, imported, or downloaded. Disabling the corresponding plugin cancels its pending helper work. Imports must identify themselves as the selected tool; a failed import or installation keeps the previous binaries and metadata. Successful remediation retries the selected playlist entry without adding it again.

The GUI Streaming section and the `[client_settings]` section of `sorotte.ini` support typed quality and cache controls. A conservative example is:

```ini
[client_settings]
streamingQualityPreset = 720p
streamingBufferTarget = 8
streamingReadAhead = 45
streamingMemoryCacheMiB = 256
streamingDiskCacheEnabled = false
streamingRecoveryPolicy = balanced
streamingStartPolicy = immediate
```

Quality and buffering values are attached as per-file options to network media that Sorotte opens in managed and attached `mpv` instances. Local files retain the player's own cache defaults and user configuration, and mpv restores those values after a stream ends. Matching per-player advanced arguments take precedence for streamed media; the GUI shows the effective value for generated streaming options.

Sorotte prevents cache-release seek loops with a generation-aware coordinator that retains room intent, blocks competing drift correction during recovery, and requires observed forward playback before accepting play. A network seek outside the observed cache uses one frozen target and one primary seek while data is fetched; advancing room timestamps do not restart it. The UI and opt-in CLI diagnostics distinguish seeking, fetching, buffer refill, ready, catching up, and explicit degradation without presenting refill percentage as media download progress or claiming an ETA. Local-file seeking remains unchanged.

Configured recovery uses bounded gentle catch-up, hard-seek and retry budgets, and explicit degradation. Sorotte clients also drive the feature-negotiated `sorottePlaybackBarrierV1` start barrier and authenticated controlled-room buffering policies. Quality downgrade remains advisory; Sorotte never changes it automatically. The transport contract for a future user-confirmed YouTube quality retry reloads only the local transport while preserving the logical room identity and frozen target; Plex can offer the equivalent only when backed by an actual transcoder-quality API. Mid-play room-wide seek barriers are future protocol work; current seek preparation is client-only.

For finite network media, an mpv `end-file` event well before the known duration is treated as a transport EOF rather than successful completion. Sorotte retries the same local transport at the last observed position with a bounded immediate-attempt budget while preserving the media generation; observed forward progress rearms that budget. On mpv builds with the curl backend, Sorotte also prefers negotiated HTTP/2 for network files when curl protocol selection is still `auto`, avoiding false EOFs caused by exhausted HTTP/3 connection-drain retries. An explicit user `curl-http-version` choice remains authoritative.

See the [Stream Synchronization Guide](STREAM_SYNCHRONIZATION.md) for every setting, exact `mpv` mapping, source-specific guidance, wire lifecycle, diagnostics, tests, and the implemented-versus-planned boundary.

## Rooms, Playlists, And Controlled Rooms

Room names are normal Syncplay room names. Controlled-room suffix parsing and controller password overrides are supported for Python-compatible flows.

Shared playlist support includes connect-time playlist load in the CLI and GUI playlist import/edit/open/shuffle/undo workflows. URL playlist entries can be restricted with trusted-domain settings.

Text playlists use one entry per line. A file starting with `#EXTM3U` uses M3U rules even when its extension is `.txt`. The desktop app resolves relative paths in these playlists from the playlist folder. If a shared entry contains a line break, saving stops before writing the file and tells you which entry to edit.

## Diagnostics

Useful CLI diagnostics:

```powershell
$env:SOROTTE_CLIENT_LOG_PLAYER_TELEMETRY = "1"
$env:SOROTTE_CLIENT_LOG_PLAYER_DRIFT_DIAGNOSTICS = "1"
$env:SOROTTE_CLIENT_LOG_RECONNECT_CORRECTION_DIAGNOSTICS = "1"
```

JSON reconnect diagnostics:

```powershell
$env:SOROTTE_CLIENT_LOG_RECONNECT_CORRECTION_DIAGNOSTICS_JSON = "1"
```

Local memory checks:

```powershell
powershell -ExecutionPolicy Bypass -File scripts/watch-sorotte-memory.ps1
```

## Troubleshooting

- If the GUI cannot launch `mpv`, set the player path explicitly in configuration.
- If managed CLI mode cannot attach to `mpv`, increase `SOROTTE_CLIENT_MPV_MANAGED_CONNECT_TIMEOUT_MS`.
- If explicit IPC mode cannot connect, confirm the IPC path matches the `mpv --input-ipc-server` path and that the player is still running.
- If server connection fails, test with a local server: `cargo run --release -p sorotte-server -- --port 8999`.
- If stored settings cause unwanted startup behavior, use `--no-store` or `--clear-gui-data`.

## Player Scope

`mpv` 0.42.0 or newer is the supported player backend in this Rust implementation. Older mpv releases and non-`mpv` players are intentionally outside the current supported client scope.
