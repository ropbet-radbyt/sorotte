# Sorotte Web preview

Sorotte Web lets a guest use a browser in the same room as a Sorotte desktop client. The host runs the existing server and a separate HTTP/WebSocket gateway. Viewers need a browser and access to the video. No Sorotte installation or permanent account is needed in the browser.

## Try it on one computer

Use the workspace Rust toolchain, Node.js with npm and add the WebAssembly target once.

```powershell
rustup target add wasm32-unknown-unknown
```

On Windows with PowerShell 7.4 or later, run the following from the repository root.

```powershell
pwsh -File scripts/web-preview.ps1
```

1. Open [the local preview](http://127.0.0.1:8090/#room=Screening) and join as a guest. The browser remembers the display name if site storage is available.
2. Choose **Open videos** and pick one or more browser-compatible MP4 or WebM files. The room playlist appears beside the player. Select the second item if you have one.
3. Open the invite in another tab, or connect the desktop client to `127.0.0.1:8999` in room `Screening`. Choose a different name for each participant. The playlist and current selection should already be visible.
4. Choose **Open local copy** in the second tab and select the matching videos. Press Play on one client, pause and seek from either client, then pick another playlist row.
5. To end the preview, run `pwsh -File scripts/web-preview.ps1 -Stop`. It stops the preview processes under `target/web-preview` and leaves other installations alone.

The launcher binds both services to loopback and isolates the room lists. Links only work on this machine. If either port is in use, the launcher exits. Pass `-SkipBuild` to reuse local builds. Restart after changes.

To try a new browser build while people are connected, run `pwsh -File scripts/web-preview.ps1 -Alongside`. This starts a second gateway on port 8091 sharing the original room server. Open the new link in both tabs. Use `-Alongside -Stop` to close just the second gateway.

## Manual launch

Install the pinned browser audio libraries and build both components. The browser player is a separate build because it runs on WebAssembly.

```sh
cd crates/sorotte-web
npm ci --ignore-scripts --no-audit --no-fund
cd ../..
cargo build --locked --release -p sorotte-web --lib --target wasm32-unknown-unknown
cargo build --locked -p sorotte-server -p sorotte-web
```

Run each command below in its own terminal. Stop each with Ctrl+C.

```sh
cargo run --locked -p sorotte-server -- --ipv4-only --interface-ipv4 127.0.0.1 --port 8999 --isolate-rooms
cargo run --locked -p sorotte-web
```

The gateway supports the following environment variables.

| Variable | Default | Meaning |
| --- | --- | --- |
| `SOROTTE_WEB_LISTEN` | `127.0.0.1:8090` | HTTP socket address |
| `SOROTTE_WEB_SERVER` | `127.0.0.1:8999` | Fixed upstream Sorotte TCP address |
| `SOROTTE_WEB_ORIGIN` | HTTP origin of the loopback listener | Exact browser origin allowed to upgrade, without a trailing slash |
| `SOROTTE_WEB_WASM` | `target/wasm32-unknown-unknown/release/sorotte_web_player.wasm` | Player binary located relative to Cargo's target directory by default |

This is a local prototype. The invitation contains a room name, which anyone who knows it can enter. Use a dedicated, trusted server with no password and no sensitive rooms. The gateway speaks plain TCP upstream. It does not handle Syncplay STARTTLS or server passwords. A remote trial would require an access-controlled HTTPS reverse proxy with WebSocket upgrades at `/session`, a matching HTTPS origin and a private upstream connection. Keep the gateway and server off the public internet. Browser origin checks alone do not authenticate visitors.

## Browser audio

When the browser lacks AC-3 or E-AC-3 support, Sorotte reads the primary audio track of an MKV and decodes it in the tab. Video still needs native browser support. A separate audio clock follows the video during seeks, pauses and speed corrections. Click **Enable sound** if the browser blocks audio. For Plex this can require a second range request stream to the same server, with CORS support and extra bandwidth. Local files stay on the device.

The gateway reads the bundles from the web crate's `node_modules` at startup. Set `SOROTTE_WEB_NODE_MODULES` to use a different location. With the bundles missing, native playback still works. [Mediabunny](https://github.com/Vanilagy/mediabunny) and [its AC-3 extension](https://github.com/Vanilagy/mediabunny/tree/main/packages/ac3) use MPL-2.0. The extension includes FFmpeg under LGPL-2.1-or-later. Its README includes the exact source revision, patch, build instructions and license files.

## Shared playlists

The first local video or Plex selection starts the room playlist automatically. **Add videos** and **Add from Plex** append items without restarting playback. Selecting a different row changes the video for the whole room. Guests who join later receive the current list, selection and position from the server.

Each viewer supplies their own media. Select multiple files to match rows by filename. The tab remembers those copies for subsequent row changes. To match a differently named version, select a single file for the current row. **Change my copy** changes the local source without editing the playlist. An unmatched row prompts for a file or Plex access. A Plex entry shares a logical item reference and metadata so each viewer can use their own credentials.

If a friend opened a local video, choose **Find on Plex**. Sign in and choose a server if there is more than one. Sorotte looks for a matching filename in that server’s movie and TV libraries. For renamed files, a unique part with the same byte count and a duration within one second can also match. The browser opens a clear match at the room’s position. If it needs help, choose a result or search by title. This works with older hosts that share just their current file when everyone reports a single filename.

The selected Plex server receives the filename and, if needed, the byte count. Matching does not edit the playlist. Each new local entry needs its own **Find on Plex** action, and the tab remembers completed matches until you leave, reload or disconnect Plex.

The browser supports adding and selecting items. Use the desktop client to reorder or remove them. As with other full-list edits, simultaneous appends from different clients can overwrite one another.

## Media and privacy

The local video stays on the viewer's machine. The tab sends the server its display name, the names of files added to the playlist, the playing file's base name, size and duration, readiness, messages and playback requests. File selection lasts until the tab closes, reloads or leaves. There is no folder indexing, streaming from another viewer or native mpv control from a website.

**Browse Plex** opens a sign-in flow using Plex's PIN service. After authorizing in the other tab, choose a server, then search for a movie, show or episode. Each viewer needs their own access. The prototype uses HTTPS `*.plex.direct` connections and the original, single-part media file. Direct Play depends on the browser's codec, track and container support. Secure server reachability, browser local-network permission, cross-origin access and Plex remote access policy can also affect playback. No transcoding, subtitle conversion, watch-history updates or Plex relay support is included.

Plex credentials are kept in the current tab. The browser remembers a random Plex device identifier so that signing in again does not register another device. The video request to Plex includes a token in its URL, so treat browser network traces and Plex access logs as private. Disconnecting clears the tab's Plex connection and unloads its Plex video. It does not revoke an authorization on plex.tv.

## Implementation and checks

The gateway forwards one bounded text frame per protocol line, with one upstream connection per tab and a 64-connection limit. The server retains playback authority. The browser uses the Syncplay-compatible guest protocol, including ping replies, state acknowledgements, transport revisions, roster, chat and manual readiness. Coordinated starts, participant telemetry, controlled-room administration and advanced recovery remain desktop features. A reconnect pauses local playback until fresh room state arrives. Browser autoplay restrictions may require a click to resume.

The WebAssembly adapter compiles the existing Rust playback coordinator source directly because the complete client-core dependency graph includes native HTTP, SQLite and extraction tools. Native adapter tests use the public client-core API. JavaScript applies commands and returns observations from the media element. The thin browser session and steady-state drift threshold are specific to this prototype.

```sh
cargo test --locked -p sorotte-web
cargo clippy --locked -p sorotte-web --lib --release --target wasm32-unknown-unknown -- -D warnings
cargo build --locked -p sorotte-cli -p sorotte-web -p sorotte-server
node --test scripts/web-plex-match.test.mjs
node scripts/web-smoke.cjs
```

Build the WebAssembly player before running the smoke test. Use Node 22 or later with Playwright available to Node, Chromium, FFmpeg with libvpx, and mpv 0.42 or newer. The optional `CHROMIUM`, `FFMPEG` and `MPV` variables select executables. The smoke test creates a synthetic clip, uses isolated loopback ports, runs a real CLI and mpv with null audio and video outputs, exercises two browser contexts, restarts the gateway and tests Plex through intercepted fixture responses. Screenshots and test media are left under `target/web-smoke-*`.
