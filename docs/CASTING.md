# Experimental room casting

A presenter can share a window with the whole room. Sorotte handles signaling over the existing login and runs an in-process str0m relay. No separate media service, reverse proxy or account is required for a local trial. The Casting plugin is enabled by default in the Windows and web clients. A server needs a media endpoint. Local previews configure one automatically.

## Try it on one Windows machine

Use a source checkout with the [web build prerequisites](WEB.md), PowerShell 7.4 or newer and a Chromium browser with H.264 and Opus. From the repository root run

```powershell
pwsh -File scripts/web-preview.ps1
```

Open <http://127.0.0.1:8090> in two browser windows. Join the same room under distinct names with remote-only mode off. To stop this preview use `pwsh -File scripts/web-preview.ps1 -Stop`. If a preview is already running, stop it before changing relay settings.

For the Windows x64 desktop client, install the WebView2 runtime and unpack the Microsoft.Web.WebView2 1.0.4402.50 NuGet SDK. The script defaults to that version in your user NuGet cache. Alternatively pass `-Sdk` with the extracted directory containing `lib` and `runtimes`. The helper uses the .NET Framework x64 C# compiler.

```powershell
cargo build --locked -p sorotte-gui --bin sorotte-gui
pwsh -File scripts/build-cast-panel.ps1
.\target\debug\sorotte-gui.exe
```

Connect to the preview server at `127.0.0.1:8999`. Keep the entire `casting` directory beside the GUI executable. Rebuild the helper after changing the shared panel. The Windows release archive includes the helper, its resources and WebView2 loader from 0.2.28 onward. Install the Evergreen WebView2 runtime if it is missing.

## Share or watch

1. Use **Cast** in the room header. On Windows it sits between **Change Room** and **Disconnect**. The `/cast` chat shortcut also works. Windows participants need an attached mpv player with a visible window. Only controllers can present in controlled rooms.
2. Review the sharing defaults. On Windows, turn **Share application audio** on or off and click **Window with app audio** or **Choose without audio**. In the web client choose a tab or window, then enable the desired audio in the browser picker. **Selecting the source starts sharing immediately.** Anyone in the room can watch, including people who join later. Use a private room if necessary.
3. Click the **Live** icon beside the presenter in the participant list or **Watch** in the room header. Windows viewers join directly in the attached mpv player without a popup. Connection errors appear in Sorotte. The presenter sees a muted local copy. Browser viewers can use the video controls for sound and fullscreen.
4. **Leave cast** returns a viewer to the paused playlist. **Stop sharing** ends the stream for everyone. Switching rooms or disconnecting ends participation. Resuming playback or changing the shared playlist ends the stream for the room.

Windows application audio uses process loopback for the selected window owner and its child processes. This avoids following reused parent process IDs. If the window identifier is unavailable or Windows cannot activate loopback, sharing with audio fails explicitly. Try video only or select the media tab with tab audio in Sorotte web. The web client uses the browser's own capture support. If a window picker stalls, close and reopen Cast and try **Choose tab**. Sorotte never requests the microphone.

A cast never enters the playlist. Starting leaves the selected item and playhead in place. Stopping leaves the room paused. Resuming playback or changing the shared playlist revision ends the cast and lets the room action proceed.

To turn casting off, use **Plugins → Casting** on Windows or **Settings → Plugins → Casting** on the web. This ends your participation and hides the controls. Discovery alone never starts capture or joins a stream.

### Quality and controls

Set your defaults under **Plugins → Casting** on Windows or **Settings → Plugins** on the web. Save settings on the web. Resolution, frame rate, codec and application audio apply when sharing. Original proportions and playback stats apply to both watching and previewing. Changes apply to the next cast. Adjustments in the picker or player only affect the current session. Viewers receive the presenter’s codec and the relay adapts quality to each connection.

Choose **720p** or **1080p** and **30 fps** or **60 fps** before choosing a source. The defaults are 720p and 30 fps. They are upper limits. The source size, refresh rate, encoder and connection determine actual quality. A small window will not gain detail from a higher limit. A server without full HD support only offers 720p. Previous desktop clients get the low layer of a 1080p broadcast to stay within their frame buffer.

Use **Codec** to choose **H.264** (default), **H.265** (HEVC) or **AV1**. The picker disables formats the current browser or WebView2 encoder and server cannot negotiate. If your preferred format is unavailable, the picker explains the change and selects a supported format for this session. An older server offers only H.264. Each viewer needs a WebRTC decoder for the selected format. The relay does not transcode. If a viewer cannot play the stream, use a compatible browser or restart sharing with H.264. Older Sorotte clients require H.264. AV1 software encoding can cost more CPU, particularly at 1080p60.

Desktop H.265 needs WebView2 to expose HEVC for WebRTC. Hardware HEVC support, the Windows HEVC extension and mpv file playback alone do not establish this. WebView2 processes the cast before mpv displays it. If a viewer lacks the required decoder, their client reports the incompatible format without interrupting other viewers.

On the web the picture follows the shared window's proportions. Use **Theater mode** (T), **Fullscreen** (F or double click), or picture in picture where supported. Fullscreen fills the display. Select **Keep original proportions** in fullscreen to avoid stretching. Viewers can pause locally (Space), return to live video, adjust volume and mute (M). These controls leave the shared playlist and its volume alone. The presenter preview stays muted.

Open **Playback stats** with the chart button or **I** in the web player. During a cast, use **Ctrl+I** in mpv. Presenters can also select **Playback stats** in the picker. The local overlay shows the actual video size, frame rate, codec, media bitrate, loss, jitter, relay transport and round-trip time when available. Presenters see both outgoing layers. On Windows, the mpv line measures the local overlay separately. A skipped frame means mpv was still handling a previous frame. Stats are sampled only while open and do not include connection addresses, room names or credentials. The web player also shows basic frame and buffer stats for ordinary local videos.

### Attached mpv on Windows

By default the full capture scales to the entire mpv window, including the area around the paused playlist picture. This can stretch the image. Check **Keep original proportions in mpv** if you prefer bars to distortion. This setting only affects your display. Any borders drawn inside the captured application are part of the source.

Minimizing the attached **mpv** window suspends local video copies and keeps just the newest frame for restore. Casting, audio and volume control continue. Keep the captured source application visible. Covering mpv with another window does not suspend the overlay.

The presenter’s control window hides after the first frame reaches mpv. Viewers never see this window. Choose a different source from the mpv window displaying the cast to avoid visual feedback. The local monitor confirms capture, not reception at another device.

WebView2 decodes viewer media and plays sound, following mpv's mute and volume up to 100%. Sorotte sends video frames through a shared buffer and reuses a temporary BGRA frame file in the Windows user temp directory. The helper copies each frame directly from the shared buffer into a memory-mapped view of that file. Windows deletes the file when the helper exits. The player renders [mpv overlays](https://mpv.io/manual/stable/#command-interface-overlay-add) 60 and 61 over the paused video and reserves 62 for stats. Avoid other scripts that use those IDs. No cast URL or media item is loaded in mpv.

**Audio may include other windows of the selected application.** Close unrelated windows or keep audio off when that matters. The picker and operating system determine what audio is available. Minimized windows can freeze the picture while sound continues. Keep the source visible. Check who is in your room before sharing.

### Check codecs and mpv preview performance

After building the preview binaries and web assets, set `CAST_BROWSER` to a compatible executable. Run `node scripts/cast-codecs.cjs` to test all three codecs or append specific choices, for example `node scripts/cast-codecs.cjs H.264 AV1`. The test uses generated video and stereo, checks the high and low layers with two viewers and exercises recovery after a missing decoder.

For the desktop benchmark, build the cast panel and run `node scripts/cast-mpv-stress/run.cjs --preview`. The test opens two dedicated mpv windows. It generates a 1080p60 source inside an isolated test helper and measures visible, minimized and restored preview phases. The test checks that remote audio and video advance throughout and the paused playheads stay put. Results are in `target/mpv-stress-attached-*/preview.json` and `resources.jsonl`. Set `CAST_TEST_CODEC` to choose another supported encoder. Set `CAST_TEST_HELPER` to a previous helper directory and append `--reference` for a baseline that still copies minimized frames.

### Reproduce the browser fallback check

Build the local preview binaries and web assets as above. Set `CAST_BROWSER` to an H.264-capable Chromium executable and `HELIUM_BIN` to the Helium executable. Run `node scripts/cast-transport.cjs` from the repository root on a host capable of encoding 1080p60. This uses generated media, separate temporary profiles and the local server. It checks the selected transport with both Helium policies, stereo audio, simultaneous playback, a failed UDP-only join and a successful retry. It then publishes over TCP from Helium to a simulated older viewer and verifies that the viewer receives 360p.

## Server operation

For loopback-only room servers, the relay automatically picks a local port. Use `SOROTTE_CAST_BIND=off` to disable it. Otherwise set `SOROTTE_CAST_BIND` to an IP and port. For a wildcard bind or port forwarding, set `SOROTTE_CAST_ADVERTISE` to a reachable address and port of the same address family.

Expose **both UDP and TCP** on that port. For example, with a bind of `0.0.0.0:28999`, publish `28999:28999/udp` and `28999:28999/tcp` in Docker and forward both protocols to the host. Use a dedicated media port separate from the room TCP listener. If the TCP port is already occupied the server warns and remains available over UDP. Remote rooms still need TLS, and the web gateway still needs HTTPS.

Each browser negotiates its own route. WebRTC prefers UDP and can use passive ICE-TCP on the same Sorotte server when UDP is unavailable. Media uses the existing room identity and WebRTC encryption. TCP is a direct connection to the media port, separate from the web gateway and room control connection. There is no external TURN service. TCP retransmission can add latency. A proxy or VPN extension blocking WebRTC or both routes can still prevent playback. Check the port in the connection error, test another browser or network, then use **Watch** to retry. If connected without video, have the presenter check that the source is visible.

The room server advertises `Hello.features.sorotteCastV2` only on TLS or loopback. The panel sends private `Set.sorotteCastV2` commands on that connection. An idle client checks for the presenter every three seconds. An open panel polls once per second. The server checks membership, presenter authority in controlled rooms, playback state and the active cast ID. It allows one presenter per room, four active rooms per server and six concurrent viewers per room. Participants expire after about 15 seconds without signaling. Capture and viewer state are ephemeral. Closing or disconnecting revokes the media link. No second room identity is created. Basic casting requires 0.2.29 or newer on both clients and the server. TCP fallback requires the updated server and a reachable TCP port. For 1080p, update the server and both clients. The previous approval-based protocol is no longer advertised.

Media uses independent encrypted WebRTC connections to the server. **The server can access the media.** It forwards encoded frames without transcoding or recording. Keep the relay on a trusted network for initial evaluation.

The presenter sends the same captured track through two encoders using the selected codec on one connection. The full-size encoder targets up to 3.8 or 6 Mbps for 720p and 6.5 or 10 Mbps for 1080p at 30 or 60 fps respectively. The low layer targets up to 360p with its own 490 or 720 kbps budget. Allow for both on the presenter's uplink, plus stereo Opus, transport overhead and bursts. The low layer can drop frames in complex scenes. The relay maps either video input to one continuous viewer track. It still accepts the earlier two-layer RID simulcast offer. Update the server before using the new presenter.

A loss report above 3% triggers an immediate downgrade. When estimated bandwidth falls below 1.4 Mbps, the relay waits 1.5 seconds if the latest report shows zero loss, or 600 ms otherwise. To recover, the viewer must sustain an estimate of at least 4.2 Mbps with reported loss below 1% for one second. Switching waits for a keyframe. A sudden bandwidth drop may still cause stalls.

During a downgrade the relay stops enqueuing the high layer immediately. It waits for a low keyframe and schedules two follow-up requests after 550 ms and 1.45 seconds. This helps a receiver that missed the first keyframe while older packets were still in flight. During an upgrade, the low layer continues until a high keyframe is available.

Low-resolution traffic alone can leave the bandwidth estimate below the promotion threshold even after a bottleneck disappears. The relay checks feedback every 75 ms. On the low layer it can restart str0m bandwidth estimation when reported loss is below 1% and estimated capacity is above 550 kbps but below 4.2 Mbps. The minimum interval is 2.5 seconds below 1.6 Mbps and 1.1 seconds otherwise. Each restart uses the lower of the estimate and 3.2 Mbps. The bandwidth check can generate a short burst of probe traffic. The usual sustained-capacity test still gates promotion.

The relay waits up to two packets or 40 ms for missing audio from the presenter. Viewers request a 120 ms audio jitter buffer where supported. This adds playout latency and the browser can choose a different delay. For viewers that negotiate RFC 2198 RED, a loss report of at least 1% enables a copy of the previous Opus frame in each packet. Protection expires three seconds after the last such report or immediately if the estimate drops below 750 kbps. This roughly doubles the audio payload while active. Other viewers receive ordinary Opus.

## Verification

After building debug server and web binaries, release player Wasm and installing web npm dependencies, run

```powershell
$env:CAST_BROWSER = 'C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe'
node scripts/web-casting.cjs
cargo test --locked -p sorotte-server --lib casting
cargo test --locked -p sorotte-gui --lib casting_panel_uses -- --ignored
```

The browser smoke uses two independent browser processes and generated video and stereo tones. It checks the saved plugin toggle, discovery, direct roster joining, stalled capture recovery, decoded frames, channel separation, viewer departure, capture shutdown, video-only sharing and presenter disconnect. Set `SOROTTE_CAST_TEST_CLIP` to a local generated video lasting at least 30 seconds to test automatic pause and playback restoration in both browsers. The ignored Windows test opens the installed debug helper, exchanges room messages and checks room-switch cleanup. It does not operate the picker. For a manual desktop check, pause a local clip in mpv and note the position. Share a different generated test window with application audio and join from the browser viewer. Resize mpv, verify both endpoints show motion, then use **Stop sharing**. Check that the same clip is still paused at the original position. Reverse the roles and use **Leave cast** to check that the browser can continue presenting.

### Attached mpv performance comparison

Use an interactive Windows desktop, the debug build and helper above, PowerShell 7, Node and Python 3. Windows GPU Engine counters must be available. Set `SOROTTE_MPV_SMOKE_BIN` if mpv is outside `C:\Program Files\mpv`. Run from the workspace root. Each trial opens a generated test pattern with quiet stereo tones and seven test players. It can take focus. Keep the source visible. The picker driver expects English controls and will only choose the unique test title.

```powershell
node scripts/cast-mpv-stress/run.cjs
node scripts/cast-mpv-stress/run.cjs --baseline
node scripts/cast-mpv-stress/run.cjs --baseline --rotate
node scripts/cast-mpv-stress/run.cjs --rotate
```

Each trial prints a directory under `target/mpv-stress-*`. Pass the four completed directory paths in order to `python scripts/cast-mpv-stress/report.py` to generate `target/mpv-comparison.html` and per-run summaries. Replay an individual network check with `node scripts/cast-stress.cjs <directory>/report.json`. The directories also contain test-only WebView2 profiles, copies of the helper, test pattern screenshots and counter logs. Share the generated report instead of the profiles.

Run `node scripts/cast-mpv-stress/run.cjs --fit` for a shorter two-player check. It verifies the 1080p feed fills both gutters of paused square clips, toggles Playback stats with Ctrl+I, and compares the restored frames and playheads. It reports actual source, encoder, decoder and overlay submission rates over eight seconds. Overlay timing includes pixel conversion, the mapped copy and mpv command acknowledgement. It cannot measure physical monitor refresh.

Run `node scripts/cast-mpv-stress/run.cjs --web-feed` with `CAST_BROWSER` set for an independent check of desktop playback. A generated 1080p60 browser source bypasses Windows window capture. On a capable, idle host the test expects over 50 fps decoded and submitted to mpv, with audio advancing.

Run `node scripts/cast-mpv-stress/run.cjs --preview` to check a generated WebView2 share with a separate desktop viewer. It samples viewer window visibility, checks that viewer playback preferences reached the helper, and measures audio and video while the presenter minimizes and restores mpv. On a host with H.265 available in the presenting browser but missing in WebView2, set `CAST_TEST_CODEC=H.265` and use `--web-feed --expect-unsupported` to verify the desktop error message.

Each participant has a separate WebView2 process tree, a TCP session and a paused 640×360 mpv player. The presenter captures a 1280×720, 30 fps test window using the system picker. Six generated users join directly. A local test adapter routes each viewer through its own shaped UDP path and collects telemetry from a private copy of the panel. Baseline trials display the video in WebView2 with mpv idle on the same clip. The attached trials enable the real shared-buffer and mpv overlay code. Audio playout is muted in the test browsers. The harness checks decoded audio progress, selected ICE routes, exact quality switches, mpv acknowledgements, player screenshots and paused positions.

Process measurements include the helper, WebView2 children and the test player. They exclude the Sorotte shell, pattern generator, relay and network shapers. CPU seconds per elapsed second represent logical cores. Private bytes measure committed process memory. The Windows GPU engine counters measure accumulated engine time and can overlap. The overlay timer starts at frame copy and ends when the helper reports mpv's acknowledgement. It excludes display scanout. Windows process writes include cache traffic. The optional physical write counter covers the entire machine.

#### Results on the Ryzen 9 7950X and RTX 4070 Ti

Four runs on Windows with Edge WebView2 159 and NVIDIA driver 621.47 passed the six-viewer network checks. The order was attached, baseline, rotated baseline, rotated attached. Each run included about 77 measured seconds. Every paused position was retained. The following averages cover two presenter observations and twelve viewer observations per mode.

| Endpoint | CPU cores, baseline → attached | Private MiB, baseline → attached | GPU 3D engine, baseline → attached | Mean of per-run p95 copy-to-ack |
| --- | --- | --- | --- | --- |
| Presenter | 0.305 → 0.476 | 556 → 603 | 5.22% → 6.67% | 11.0 ms |
| Viewer | 0.092 → 0.196 | 423 → 502 | 0.43% → 1.60% | 15.7 ms |

The presenter encoded and previewed about 29.3 fps. Clean viewers averaged 29.2 acknowledged updates per second at 720p with no reported video freezes. Each constrained viewer switched down and up exactly once. For the four capped paths, the longest gap per path was 0.95–1.06 seconds and recovery took 3.39–4.40 seconds. Both 6% loss paths recovered in about 2.45 seconds. The lossy viewers decoded 29.2 fps at 360p but averaged 25.2 mpv updates per second on that layer. They skipped 45 and 48 incoming frames during the 15-second loss phases while a draw was pending. A bounded latest-frame slot is worth comparing with the current busy-frame discard policy.

Each full-resolution endpoint moved about 103 MiB/s of BGRA frames. Machine-wide physical writes averaged 2.69 MiB/s during the rotated baseline and 11.49 MiB/s during the rotated attached trial. Those measurements include unrelated background activity. Timing and GPU usage varied between runs. These short loopback trials do not establish real WAN, low-end hardware or long-session performance.

### Per-viewer stress test

Use the same prerequisites as the browser smoke. From the repository root run

```powershell
node scripts/cast-stress.cjs
node scripts/cast-stress.cjs --dense
node scripts/cast-stress.cjs --audio
node scripts/cast-stress.cjs --six
node scripts/cast-stress.cjs --six --rotate
```

The default run uses a generated moving canvas, two audio tones and four independent browser viewers. Use `--dense` for a more demanding canvas. For a real WebView2 source run `node scripts/cast-stress.cjs --desktop`, optionally with `--rotate`. Join the printed loopback address and room in the Windows client. Share a moving 1280×720 window with application audio within two minutes. Keep the source visible until the run completes.

The separate `--audio` comparison uses two viewers with the same generated source. One offers RED and the other offers plain Opus. Both get 6% random packet loss and 30 ms of additional round-trip delay for about 15 seconds. The test checks decoded stereo separation, verifies redundant packets on only the RED path and reports lost packets and concealed audio for both. Loss applies per datagram, so audio loss counts can differ.

Each viewer has a separate loopback UDP proxy. The harness substitutes only the port of the server candidate and checks the selected ICE path on every sample. It applies a downstream bandwidth limit with a 120 ms queue, symmetric delay and seeded downstream packet loss. The server never receives the test schedule. All participants start on unrestricted links.

| Elapsed time | Network change |
| --- | --- |
| 0–6 s | Establish the 720p baseline |
| 6 s | Limit A to 900 kbps |
| 16 s | Also limit B to 1,050 kbps with 20 ms of added delay each way |
| 26 s | Restore A while B stays limited |
| 41 s | Restore B and give C 6% loss with 15 ms of added delay each way |
| 56–76 s | Restore all paths and check recovery |

The rotated run moves the same conditions to D, E and F. Sampling is approximately twice per second. The test checks browser-reported decoder and video element heights, connected transport, H.264 and Opus, and advancing frames, audio samples and playback time. It requires the requested resolution throughout the final three seconds of a changed path and throughout every phase for unchanged paths. A viewer must show exactly one resolution change per imposed or lifted restriction. The test reports frame rates for each resolution, video freeze duration, audio buffer delay, concealed samples and redundant audio packet counts. When RED is negotiated, the loss phase must deliver redundant audio traffic to the proxy. Passing the layer checks can still include stalls during transitions.

Raw measurements go to `target/cast-stress-*.json`. Replay a saved run with `node scripts/cast-stress.cjs target/cast-stress-web.json`. The file contains counters and link settings, with no SDP or recorded media.

### Initial measurements

Two 76-second trials used the debug Sorotte relay, the Windows WebView2 helper capturing a generated mpv test window with application audio, and six independent Edge 159 processes. A test adapter passed the helper's commands over one Sorotte TCP session. Each viewer joined through the web gateway. The second trial swapped the three constrained viewers with the three controls.

| Link condition | Time to 360p | Time back to 720p |
| --- | --- | --- |
| 900 kbps | 2.9–5.8 s | 5.3–10.2 s |
| 1,050 kbps and 40 ms added RTT | 1.5–6.3 s | 4.9–11.6 s |
| 6% configured loss and 30 ms added RTT | 1.0–1.5 s | 1.9–2.0 s |

All control paths stayed at 720p and averaged 29.3 decoded frames per second with zero additional video freezes. The bandwidth-limited paths accumulated 0.76–5.67 seconds of frozen video each. Lossy paths reported 0.87–1.29 seconds of audio concealment each. Some control paths also reported up to 0.28 seconds of concealment despite no audio packet loss.

Two further four-viewer web trials ended with everyone back at 720p. The regular canvas trial missed one recovery deadline at 13.6 seconds against a 12-second limit. The dense canvas trial passed the resolution checks at only about 7 fps, including the unaffected viewer. These results establish independent layer selection on loopback. Cross-network reachability, sustained load, transition smoothness, generic browser compatibility, automatic desktop packaging and production hardening remain open.

### Transition tuning

The relay now stops forwarding the high layer on downgrade, requests a follow-up keyframe and periodically probes for spare bandwidth. Earlier trials exposed a premature upgrade under packet loss and a brief downgrade on a lossless path during a dense scene. The relay now requires sustained low loss before upgrading and tolerates longer lossless dips.

All four repeat trials passed. Each restricted viewer displayed one downgrade and one upgrade, and every unrestricted viewer stayed at 720p. The table averages **only the 900 and 1,050 kbps paths**. Frozen time is cumulative per viewer over the whole trial. Recovery is time from removing the cap to observing 720p, sampled about every half second.

| Source | Capped paths | Frozen before | Frozen after | Recovery before | Recovery after |
| --- | ---: | ---: | ---: | ---: | ---: |
| WebView2, two six-viewer trials | 4 | 3.52 s | 0.91 s | 8.01 s | 3.64 s |
| Browser, four viewers | 2 | 1.79 s | 0.81 s | 10.90 s | 3.39 s |
| Browser, dense scene, four viewers | 2 | 2.53 s | 1.41 s | 3.87 s | 3.89 s |

The four capped desktop paths reached 360p in about 1.46 seconds and returned to 720p in 2.42–4.85 seconds. The two desktop paths under 6% loss took about 2.43 seconds to recover, slightly longer than before. One desktop control recorded a 235 ms freeze during another viewer's recovery with no recorded packet loss. The other five had no freezes.

Dense video still ran at about 7 fps. Recovery after 6% packet loss rose from 2.92 to 7.26 seconds for the dense scene and fell from 2.91 to 1.94 seconds for the regular scene. Average concealed audio on capped paths fell from 192 to 86 ms for WebView2 but rose from 588 to 695 ms for the regular browser scene and from 511 to 798 ms for the dense scene. Concealment counts replacement samples and can occur even on controls. These single-run comparisons per profile show local behavior under simulated limits. Timing and encoding load vary between runs.

### Independent encoders and audio protection

In the dense browser scene, capture ran at 30 fps while the original encoders produced about 7–8 fps. Raising the shared bitrate alone overloaded the low layer. With independent encoders, the unrestricted viewer averaged **29.1 fps** compared with **7.1 fps** before. Restricted viewers averaged 20.6–24.1 fps across the trial. During intervals entirely at 360p they decoded only 6.4–6.7 fps. All four final trials passed the same resolution and recovery checks. None of the unrestricted viewers changed layers or reported a video freeze.

Each pair below compares the transition-tuned build with the independent encoders. The first two columns measure cumulative concealed audio over the entire trial. The last two measure only the 15-second loss phase, using samples within that phase.

| Source | Capped paths before | Capped paths after | Loss phase before | Loss phase after |
| --- | ---: | ---: | ---: | ---: |
| WebView2, two trials averaged | 86 ms | 19 ms | 991 ms | 50 ms |
| Browser, regular | 695 ms | 125 ms | 708 ms | 161 ms |
| Browser, dense | 798 ms | 11 ms | 828 ms | 47 ms |

In a separate simultaneous comparison at 6% random loss, the RED viewer lost 45 audio packets and concealed 65 ms. The plain Opus viewer lost 35 and concealed 693 ms. Both decoded the generated 750 Hz and 1,500 Hz tones on separate channels under loss. The proxy observed 738 redundant packets on the protected path and zero on the other.

Average frozen video on capped paths increased from 0.91 to 1.41 seconds on desktop and from 0.81 to 1.61 seconds in the regular browser scene. The dense scene changed from 1.41 to 1.43 seconds. Mean time to regain 720p on the same paths was 3.52 seconds on desktop, 3.88 seconds in the regular browser scene and 3.16 seconds in the dense scene. The observed audio buffer averaged about 118–142 ms per viewer. The larger video budget and additional buffering trade bandwidth and latency for motion and sound continuity. These results come from simulated downstream restrictions on loopback. They do not cover a limited presenter uplink or a real WAN.
