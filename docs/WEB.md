# Sorotte Web preview

Sorotte Web lets a guest use a browser in the same room as a Sorotte desktop client. The host runs the existing server and a separate HTTP/WebSocket gateway. Viewers need a browser and access to the video. No Sorotte installation or permanent account is needed in the browser.

## Join from a hosted link

Open the host’s HTTPS address, enter a display name and the room name, and choose **Join room**. **Copy invite link** includes the room name so the next guest only needs a display name. A desktop viewer can join the same room using the usual Sorotte server address. The guest needs no local gateway, mpv or Sorotte account.

To use a phone or another browser as a remote, first join the room on the device that will play the video, including a Sorotte desktop client using mpv. On the second device check **Join as remote control only** before joining. Use Play, Pause, the seek buttons, or the playlist. The remote follows the room clock, skips media matching and can use `/next`. Updated servers treat it as a spectator during coordinated starts. Older servers can count it as an unsupported viewer and block automatic starts. Leave the remote disconnected during preparation on those servers. Room controller restrictions still apply. To switch to watching, leave and rejoin with the option cleared. An mpv instance running independently of Sorotte cannot receive room commands.

The site is for a guest-enabled server. Anyone with access to the site can join as a guest under the server’s normal rules. Room names and invite links are not passwords. The gateway does not grant controller rights. Each participant needs a playable copy, their own Plex access or access to the shared YouTube video. To match files automatically, add folders or sign in to Plex in **Media sources**. The HTTPS site has separate storage from the local preview. Saved permissions and logins cannot migrate from 8090.

## Host the web client

The [Compose example](../deploy/web/compose.yaml) adds one gateway to an existing Docker network with SWAG and a Sorotte server accepting STARTTLS on TCP 8999. The [SWAG example](../deploy/web/sorotte.subdomain.conf) adds two HTTPS virtual hosts. It leaves the native TCP listener alone.

1. Set up two DNS names with valid certificates on SWAG. Replace `watch.example.com` and `player.example.com` throughout **both** files. Use a dedicated player hostname without other apps or credentials. YouTube scripts run there, outside the main site’s storage.
2. Adjust the external network name, internal Sorotte destination and TLS name in Compose. The TLS name must match the **room server’s** certificate even when its internal Docker name differs. Keep the gateway port private. Only the proxy needs to reach it.
3. From the repository root, build the gateway, Wasm player and audio libraries. Use a unique tag for each release.

```sh
docker build -f Dockerfile.web -t sorotte-web:release1 .
printf 'SOROTTE_WEB_TAG=release1\n' > deploy/web/.env
docker compose -f deploy/web/compose.yaml up -d --pull never
```

4. Install the customized `sorotte.subdomain.conf` in SWAG’s `/config/nginx/proxy-confs/`. Check for competing virtual hosts first. Run `docker exec swag nginx -t` and, on success, `docker exec swag nginx -s reload`. The sample uses Docker DNS and limits joins and concurrent room sockets by client address. If you run another proxy in front of SWAG, ensure these limits see the correct client address.
5. Open the HTTPS site from a fresh browser. For an automated check, install the web development dependencies as in the manual build below and run `node scripts/web-hosted.cjs https://watch.example.com` with the real origin and no trailing slash. Set `BRAVE` to your browser executable if needed. Two temporary Brave profiles join a random test room, exchange chat, load a public YouTube video, play, pause and rejoin. An optional second argument such as `watch.example.com:8999` also checks the saved desktop route through the local preview. Test names and playlist entries can appear in server history.

To update, build a new tag, change `SOROTTE_WEB_TAG` in the deployment’s `.env` and repeat the Compose command. To roll back, select the previous tag. Only the web gateway is replaced. To withdraw web access, disable the new SWAG file, validate and reload SWAG, then stop the web Compose service.

## Shared client behaviour

The browser compiles the Rust client session and playback coordinator to WebAssembly. Both clients use the same command dispatcher for file publication, roster refreshes, readiness and chat. A seek keeps any pending Play or Pause request until the room acknowledges it. If you press Play or Pause before a seek finishes, the browser waits for the room to confirm that seek before sending the follow-up. The updated server can apply the queued control across edits to other rows. A competing seek or a change of video cancels it. Desktop also interprets controls used directly in mpv.

Playlist additions preserve existing rows and skip equivalent YouTube links. The desktop and web clients share filename matching, the decision to search Plex by byte count, and checks for incomplete size results. The browser owns permission prompts, scanning and network requests. The two players share stall timing and retry accounting. An unchanged cache status in mpv preserves a user pause, including while a seek settles. Each adapter supplies its own progress observations and reloads its own player.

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
2. Choose **Open videos**, **Browse Plex** or **Add YouTube** and add a couple of videos to the room. Select the second row and seek ahead.
3. Open the invite in another browser. Before joining, open **Media sources** and add a folder containing your copies, connect Plex, or do both. Use a different display name in each browser. You can also connect the desktop client to `127.0.0.1:8999` in room `Screening`.
4. Join the room. The second browser should find the selected video and follow the room position. Pick another row on the first client and check the source shown under the second player.
5. To end the preview, run `pwsh -File scripts/web-preview.ps1 -Stop`. It stops the preview processes under `target/web-preview` and leaves other installations alone.

Keep using [http://127.0.0.1:8090/](http://127.0.0.1:8090/) in the same browser profile. Switching to another port or to `localhost` gives Sorotte separate browser storage. Saved Plex sign-ins and folder references stay with the original address.

The launcher binds both services to loopback and isolates the room lists. Links only work on this machine. If either port is in use by another application, the launcher exits. Pass `-SkipBuild` to reuse local builds.

To update an existing preview, run `pwsh -File scripts/web-preview.ps1 -GatewayOnly`. It builds first, then replaces the gateway on 8090 while the room server keeps running. Playback may pause briefly while tabs reconnect. Reload the page when ready to use the new browser code.

## Join your desktop server

Save the server address and any server password in Sorotte desktop. Start the preview with `pwsh -File scripts/web-preview.ps1 -DesktopServer`. If the preview is already running, use the following command to update just the gateway.

```powershell
pwsh -File scripts/web-preview.ps1 -GatewayOnly -DesktopServer
```

Reload [Sorotte on 8090](http://127.0.0.1:8090/). Check the selected **Sorotte server**, enter your display name and the exact room name from the desktop client, then choose **Join room**. Use a different display name if the desktop client is also connected. **Local preview** still connects to the separate test server on this computer. Tabs already in a local room stay there until you choose to switch.

The gateway reads the desktop settings at startup. It uses the desktop TLS checks and adds the server password token to the login only after verifying TLS, even if the saved settings permit plaintext. The browser receives the server address and supplies its own display name and room. It does not receive the password, login token or room controller credentials. Desktop mode does not sign the browser into Plex.

Only enable this on a trusted computer. Anyone able to use this local gateway can join rooms with the saved server login. Desktop mode requires an exact loopback origin. Keep the gateway private and do not forward its port. A copied invite includes the room and selected server in the URL fragment and still opens on loopback.

To pick up changes to the saved address or password, refresh the running gateway with `-GatewayOnly`. Reload the page if the server changed. Use `-GatewayOnly -DesktopServer:$false` to return to isolated mode. After a full stop, pass `-DesktopServer` again to enable the saved login.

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
| `SOROTTE_WEB_SERVER` | `127.0.0.1:8999` | Fixed host and port. Hosted mode requires verified STARTTLS |
| `SOROTTE_WEB_DESKTOP_SERVER` | `0` | Set to `1` to offer the saved desktop connection as a second destination on loopback |
| `SOROTTE_WEB_ORIGIN` | HTTP origin of the loopback listener | Exact browser origin without a trailing slash. HTTPS selects hosted mode |
| `SOROTTE_WEB_PLAYER_ORIGIN` | Dedicated loopback player in local mode | Required separate HTTPS origin in hosted mode |
| `SOROTTE_WEB_TLS_NAME` | None | Required DNS name on the Sorotte server certificate in hosted mode |
| `SOROTTE_WEB_WASM` | `target/wasm32-unknown-unknown/release/sorotte_web_player.wasm` | Player binary located relative to Cargo's target directory by default |

The isolated local preview uses plain TCP. Keep that connection on a trusted test network. Hosted mode uses a single fixed server, requires verified TLS, and refuses the desktop credential option. The proxy forwards the original Host and Origin and upgrades WebSocket requests at `/session`. Origin checks do not authenticate visitors. Use this configuration only for a server that permits guest access.

## Watching in the browser

Once a video opens, **Ready** sits beside **Play** so you can change readiness in fullscreen too. Before choosing a video, look beside **Copy invite link**.

**Theater mode** widens the player and hides the room name and invite button. On desktop, use the sidebar button beside Theater mode to keep Chat, In the room and Room playlist on the right. Press it again to move them below the video. This choice is saved in the browser. Leaving fullscreen restores the previous layout.

The player and playlist prefer the title from YouTube, Plex or the file’s embedded tags. Hover over the title to see the original name. Local titles stay in this browser. File matching and room messages still use the original identity and privacy settings.

Fullscreen controls fade after 2.5 seconds of inactivity. Move the pointer to the bottom edge, tap the picture or use Tab to reveal them. A tap on a local or Plex video changes control visibility without starting or pausing the room. YouTube handles taps inside its own frame. Use the strip beneath it for room controls. If a mobile browser can't put the player into system fullscreen, it fills the tab.

## Using a phone

Join with a name and room. In portrait, switch between **Chat**, **People** and **Playlist** below the player. Chat shows unread messages when another panel is open. In landscape on wide phones the panels sit beside the video. Track selection and settings can scroll independently of the player. If a mobile browser blocks playback, tap **Enable playback**. You can use Plex without granting access to any folders.

Enter `/help` in chat for local commands. When the server disables chat, the input still accepts commands such as `/list` and `/offset`. The web client uses the desktop command parser. Commands that need desktop features stay local and return an explanation.

## Rooms and controllers

The join page and **Rooms** show your six most recent confirmed rooms for the selected server. Choose a name to fill the join form or switch rooms. An invite still supplies the initial room. **Clear** removes that server's list. The browser keeps up to 24 entries across servers, with no controller passwords. On a shared device, turn off **Remember recent room names** in Settings to remove all entries and stop saving them. Rejoining on tab reload is a separate setting.

After joining, open **Rooms** to see the rooms and viewer counts your server shares. Select a room or enter a name to switch on the same connection. During a switch Sorotte stops the old player and disables chat and controls until it receives the destination membership, playlist and clock. If the server rejects the switch, Sorotte reconnects to the last confirmed room. Desktop and browser clients apply the destination clock after confirming membership, even if the clock arrives first. Returning after someone changes videos follows the new row and room position. Changing rooms clears the previous chat and manual file choices. Authorized folders and Plex remain available. A network reconnect to the same room keeps your current copy and subtitles. For a video shared without a playlist, the browser waits for the room clock and compares the file details still available from the same host. Hiding or showing the name or size keeps your copy and subtitles open. If another viewer takes over hosting while your player stays connected, Sorotte remembers the new host’s current copy. After a disconnect, at least one detail from that host must still agree and none can conflict. If every host hides the name and size, two videos with the same duration can be indistinguishable. For a controlled room, use a controller password in the desktop format, for example `AB-123-456`. Creating a controlled room gives it a new name. Sorotte reserves 14 characters for the prefix and controller suffix. With the standard 35-character limit, start with a name of up to 21 characters. Existing controlled rooms can use the full 35 characters. Colons in names such as `Film 20:00` are preserved in invites. Share that room name with viewers. Only people who should be able to control playback need the password. Enter it in the controller field, outside the room name. The tab can reuse it during a network reconnect. It is omitted from invites and saved sessions.

## Playback settings

**Settings** saves preferences for this browser origin. The default is manual playback with independent buffering. For a coordinated start, choose **Wait for everyone eligible**, **Wait for a quorum** or **Wait for the controller** before starting a new selection. Each viewer chooses **Ready**. During preparation, the player’s main button also offers **I’m ready**, just like pressing Play in mpv. Seeking becomes available when preparation ends. A remote waits for the viewers. The server decides when the required viewers and players are ready and applies its timeout policy. Compatible clients show individual playback status in the roster, separately from the viewer’s Ready choice. Set the quorum percentage, timeout, timeout action and maximum buffering pause in Settings. With **Ask controller**, an authorized player or remote can choose **Play** or **Stay paused** after the timeout. A remote can answer without becoming a required player. You can also join ready. Older servers support the desktop countdown with a minimum viewer count and an optional same-filename requirement.

The buffering policy can keep the room playing or ask the server to pause for the controller, any eligible viewer or a quorum. The viewer whose selection the server accepts supplies the policy, including after a chat command or natural advance. When a remote selects a video, the updated server delegates that job to one authorized player. It prefers a player sharing file details, then the longest-standing eligible member. That player applies its own settings. With no eligible player, start playback manually. Joining an existing video, reconnecting or changing your copy does not start a new room policy. The updated server confirms which player can start each selection. An edit to another row leaves that permission with the original player. If someone presses Play or seeks before that player finds a copy, the late player joins at the current room time. The rewind, skip-ahead and slowdown thresholds adjust the shared desktop drift correction policy. **Seek step** sets the jump size for the playback controls. **My time offset** shifts playback on this device without moving the room clock. Positive values play ahead. A negative offset holds the first frame in both the browser and mpv until the room catches up. If you pause, seek, replay or change your offset during the wait, the player follows the new room time and offset. People shows the player as paused during this wait. If your copy finishes early, Play and Pause still control the room. Even if an offset puts the only player on the last frame before Play, the room waits for the selected video’s end before finishing or advancing. Use **Undo seek** to return to the room time before the last seek, even when your copy reached the beginning or end. Undo cancels an unsent seek first. If a rewind is already on its way to the server, Undo waits for confirmation before restoring the original position, including the final frame. A seek rejected by the server leaves the previous Undo position intact. Selecting another video or leaving the room clears this history. This also applies when a host replaces a video without using a playlist. On an updated server even a queued seek from the previous video is discarded. The skip buttons and commands such as `/seek 3` and `/seek +10` use room time even with a personal offset. They use the selected video’s duration when known, including when your copy is shorter or longer. Repeated skips add up while the server confirms earlier commands. During a delayed reply, both clients remember the latest seek and Play or Pause for the same selection. Toggle follows the requested state even if the player still shows the previous frame. A rejected command or a change of room or video cancels queued controls. If you press **Undo seek** and then skip, the skip starts from the restored position. Dragging the playback slider uses the time displayed on your player. Changing videos, hiding the slider or changing its range cancels the current drag or held key. Start a fresh gesture after the slider returns. If a roster refresh blocks a playback command, it stays in the chat box. Check the current video before pressing Enter again. If the room rejects a seek that was already sent, the sender sees a notice and can retry. YouTube uses seeks for large differences because the embed only supports discrete speeds.

Use `/next` to select the next row even with private file details or a different local copy. A short alternate copy cannot advance or pause the room at its own end while another player reports a longer duration for the selected file. A matching name or filename hash takes priority over hidden names and alternate copies. If no name identifies the selection, private durations still count. When those lengths disagree enough to make the duration uncertain, a remote hides its slider and room-time commands have no upper limit. Upgrade both clients and the room server for protection against a delayed end event after a pause, seek or room change. The updated server checks the current duration before accepting automatic Next or a final pause. If a longer matching copy arrived or another row changed, the player can retry at the new end once the server confirms the same video is still playing. An mpv player that reaches its last frame early waits for the room, even across pauses, edits to other rows or offset changes that keep it at the end. Rewinding into the video reactivates the player. If you seek to the last frame while paused, pressing Play lets the room finish or advance even when mpv is the only player. After a reconnect or room switch, Sorotte checks the selected video against the new room clock before it can finish. Changing a local offset while a seek is pending keeps the new target until the server confirms or corrects it. Skipping to the end of the last video during playback pauses the room there. After the server confirms the end, pressing Play in Sorotte or typing `play` in the desktop CLI restarts the video from zero for everyone, even if you joined later or skipped forward again. This also works without a playlist when an updated browser reports the end to an updated server. If a longer matching copy joins, Play resumes from the paused position. If it leaves while the same selection is still paused there, Play restarts from zero again. Without a playlist, one original player must also have kept sharing the video. Pressing Pause again at a confirmed end keeps replay available. A forward skip at that point leaves replay and Undo intact even when only a shorter copy remains. If you skip back and immediately skip forward, Sorotte waits for the server to accept the rewind before returning to the end. People shows when a local player has ended even if the room is still playing. If the remote reaches the endpoint without confirmation, enter `/seek 0` and press Play. Seek back to a different position to resume there instead. If only your local copy has ended, Pause still pauses the room and Play resumes from the room position. Sorotte checks mpv’s end-of-file flag before treating a pause at the last frame as a button press. An automatic stop on a shorter copy or a player with a positive offset leaves the rest of the room playing. Older servers lack the end confirmation and cannot reject a late start request after someone else has taken over.

The browser remembers volume, mute and preferred track languages. If **Rejoin this room when I reload the tab** is enabled, reloading the same room and server in that tab rejoins with the previous identity. Editing the join form while the page loads cancels automatic rejoin for that visit. If a startup file fails to load, choose **Reload and retry**. That retry keeps your edits to the name, room and remote control option in the current tab. You can check the form before joining. **Leave room** clears the saved session. The server supplies the clock and playlist. A reload loses files opened for this tab only. Use saved folders or Plex for automatic matching after reload. During a network interruption, playback pauses while the desktop session schedules retries. A replacement socket can reuse the same room’s readiness token in memory.

If **Your player is out of sync** appears, choose **Sync my player** to jump to the room’s current position with your personal offset. This works even when the room’s seek controls are locked. Only your player moves, so you may skip some video. If your copy can’t seek yet, wait for the button to appear or choose **Change my copy**.

If a seek hangs or the browser stops advancing during playback, **Reload video** becomes available after three seconds. After eight seconds Sorotte automatically tries a fresh decoder once and follows the current room time, even if the room was paused when you sought. A Plex conversion gets a fresh session. If playback still cannot advance, you can retry locally without reloading the page or asking a controller to seek.

## Audio and subtitles

In **Settings → Languages**, choose a preferred audio and subtitle language for files and Plex originals. The defaults are Japanese audio and English subtitles. If the preferred tracks are missing, the browser keeps the file’s default audio and leaves captions off. Choose **Off** to disable automatic subtitle selection. An explicit choice for an open copy takes priority on replay.

Use the selectors below a local or Plex video to switch tracks for your player. Choices stay local. Audio selection depends on browser or bundled decoder support. Matroska, WebM and MP4 tracks are inspected in the tab. Some Plex servers may block the extra range reads. A decoder failure falls back to browser audio.

Select a native subtitle track or an indexed Matroska track. **Open subtitles** also accepts local UTF-8 SRT, WebVTT, ASS and SSA files up to 8 MB or PGS bitmap subtitles in a SUP file up to 64 MB. If the video changes while the chooser is open, pick the subtitles again for the new video. Replaying or rewinding the same copy keeps attached files and the current choice, including **Off**. Choosing another video or another copy clears the attachments. The browser renders ASS styles with libass and can load embedded fonts. It falls back to plain text if the renderer fails to start. Compressed tracks or Matroska files without a usable cue index may require an external file. Selecting embedded subtitles can read extra clusters near playback from the local file or Plex. YouTube manages its own tracks.

When the browser lacks AC-3 or E-AC-3 support, Sorotte reads the selected audio track and decodes it in the tab. Video still needs native browser support. A separate audio clock follows the video during seeks, pauses and speed corrections. Click **Enable sound** if the browser blocks audio. For Plex this can require a second range request stream to the same server, with CORS support and extra bandwidth. Local files stay on the device.

The gateway reads the bundles from the web crate's `node_modules` at startup. Set `SOROTTE_WEB_NODE_MODULES` to use a different location. With the bundles missing, native playback still works. [Mediabunny](https://github.com/Vanilagy/mediabunny) and [its AC-3 extension](https://github.com/Vanilagy/mediabunny/tree/main/packages/ac3) use MPL-2.0. The extension includes FFmpeg under LGPL-2.1-or-later. Its README includes the exact source revision, patch, build instructions and license files.

## Shared playlists

In an empty room, **Open videos** starts the room playlist. After the last row is removed, the updated server clears the old file announcements for everyone, including late joiners. The browser waits for the new roster before offering to open videos. A fresh announcement counts even if the same person reopens the same file. If a host shares a file without a playlist, **Open local copy** attaches one video at the current room time. Your shared file settings still apply and you can do this without controller access. If other viewers hide their filenames or use different copies, you can still choose a local file privately. **Add videos**, **Add from Plex** and **Add YouTube** append items without restarting playback. Selecting a different row changes the video for the whole room. While that choice is awaiting confirmation, the browser disables other rows and asks you to wait if you use a playlist command. Guests who join later receive the current list, selection and position from the server.

## YouTube

Choose **Add YouTube**, paste a link to one video and select **Add to playlist**. If something is already playing, select the new row when you want to switch. You can also add a YouTube link in the desktop client. Everyone follows the selected video without searching their folders or Plex. Use Sorotte’s controls below the video to play, pause and seek for the room. Choose **Enable playback** if the browser requires a click.

Both clients recognize watch, youtu.be, Shorts and embed links. When adding a video from a playlist or Radio mix, paste the link for the individual video. Sorotte shares a watch link with just its video ID. Whole YouTube playlists and live streams are outside this preview.

If a participating player has no file, has a different YouTube video, or reports a playback failure, the server keeps the room paused and tells whoever pressed **Play**. Check the player list. On a desktop that failed to open the video, open **Stream Support** and choose **Retry URL**. Press **Play** again after the players load. Remote controls and legacy clients without playback support do not hold up a manual start.

Desktop mpv follows the room's timing even if a YouTube URL contains its own start or end time. When the desktop player uses adaptive formats, it can skip extra manifest requests on the first attempt. If that attempt cannot open the video, it retries with normal extraction and format checks. It can also retry if the first frame stalls for eight seconds without cache progress or an unopened track immediately reports the end of the video. A failed track's final position stays out of the room clock. Startup recovery allows at most two retries.

On the web, selecting a video connects each viewer directly to [YouTube’s embedded player](https://developers.google.com/youtube/iframe_api_reference). The local preview loads it on a separate loopback origin, `http://sorotte-player.localhost:8090`, to keep third-party scripts separate from saved folder and Plex access. Keep opening Sorotte at [the usual address](http://127.0.0.1:8090/).

Open the YouTube gear menu inside the video to choose quality or a different audio track when available. Use Sorotte’s buttons below the player to control playback for the room. **Settings → Languages** requests English captions by default, separately from file preferences. The player language controls YouTube’s interface. YouTube determines the available audio tracks.

When you seek back beyond the desktop player’s cache, mpv may show the requested time without loading any frames. If that seek is still stuck after two seconds, Sorotte can reopen the same YouTube video once at the requested time. mpv can reuse the streams it already resolved until 15 seconds before the first media URL expires. If an expiry is missing or too close, Sorotte asks yt-dlp for fresh streams on the next recovery. Expiry alone never interrupts playback. Other viewers keep playing. With Balanced recovery, the desktop can jump to the current room time once it is safely buffered.

An mpv seek can reach Sorotte as a new room position without an explicit seek flag. For YouTube, the browser compares the incoming position with the previous room clock projected to the same instant. A jump at least as large as the desktop hard seek threshold (8 seconds) sends the new target through the shared coordinator. An old or rejected state cannot trigger this correction.

The browser updates its controls and the shared coordinator as each YouTube timestamp arrives. After buffering, the coordinator can make one additional seek if the embed has resumed more than 350 ms behind the room. During ordinary playback the browser keeps its 500 ms threshold so that small timing fluctuations do not cause repeated seeks.

Each viewer needs access to the video. Some videos disallow embedding, and viewers can see different ads or buffering delays. When the room is playing and YouTube stops advancing for seven seconds, the affected tab reloads its player once and catches up to the current room position. The room and other viewers keep playing. If YouTube still cannot play, choose **Retry YouTube** or open the room invite in another browser. A new browser has its own folder permissions and Plex login.

## Automatic matching

Configure **Media sources** before or after joining. Sorotte checks the current selection on join, when the room changes videos and when a source becomes available. Explicit copies chosen for a row take precedence. Otherwise the tab waits for local scans to finish and checks the following sources in order.

1. **Local folders** are scanned recursively. Sorotte tries the original filename in a Plex entry before its title. It skips inaccessible files and checks the byte count when available. For each name the browser prefers an exact case match, then the earlier folder in the list, then the shallower path. If equally ranked files remain, Sorotte leaves the choice open and checks Plex. If a Plex entry has no name match, Sorotte looks for a single local video with the same byte count and verifies its duration within one second. This lookup checks current file sizes each time so it can recognize completed downloads and replacements. It may take longer on a large folder. A tie or an unreadable candidate prevents an automatic size match.
2. **Plex** uses the viewer’s selected server. A Plex reference on that server identifies a specific library item. Sorotte checks its versions against the file details. For another server or a local playlist entry, it searches the selected server by filename. A renamed file can match by unique byte count and a duration within one second. When the server returns several possible copies or incomplete results, choose a version or search by title.

The selected Plex server can receive the filename and byte count. Automatic matching also works for older hosts sharing one unambiguous filename. Resolving a video leaves the playlist and room clock alone. To override the result, use **Change my copy** or **Browse Plex**. The browser preview has no content fingerprinting or fuzzy episode matching.

When a match fails, the player explains missing access, conflicting file details, ambiguous candidates or incomplete Plex results. Choose **Retry match** after correcting the problem. A retry uses the current folder index. Rescan a folder in **Media sources** if its contents changed.

Choose **Edit** on the room playlist to import a text, M3U or M3U8 list, shuffle, move or remove rows, undo the last edit or clear the list. The playlist on arrival is the starting point for Undo. You can undo edits made during this visit, including an edit made by another person. Import reads the list locally and shares its entries. HLS streaming manifests are skipped. At the end of a video the desktop playlist policy selects the next entry. Enable **Repeat the playlist** to wrap back to the first entry, or **Repeat a single video** for a one-item list. On an updated server a browser can repeat a single item or use `/next` to restart it even when readiness is disabled. Reordering keeps the active video and its position. Removing the current row selects a remaining video if available. Clearing the list stops playback. A playlist edit affects everyone. On a Sorotte server the editor waits for the updated playlist and room clock before accepting another edit or seek, even with readiness disabled. On servers that support guarded edits, a rejected edit leaves the room and its Undo history unchanged. Retry against the updated playlist. Concurrent additions keep each new video once when the original rows still start the list in the same order. Equivalent YouTube links count as one video. **Insert after current** stays tied to the selected video. If the selection changes while you choose a list, reopen the picker to try again. Older servers can still overwrite simultaneous edits.

In rooms without a playlist, the first person to share a file is the host for that video. Changing the host's video resets playback controls. Other viewers can change their own copies without unloading anyone else's player or subtitles. When the host stops sharing, the earliest remaining publisher takes over. The room follows the longest remaining copy, even if several people leave in quick succession. When the last copy disappears, pending controls and Undo expire before another video starts.

## Media and privacy

The local video and folder index stay on the viewer's machine. The tab sends the room server its display name, playlist entries, the playing file's base name, size and duration, readiness, messages and playback requests. In **Shared file details** you can hide or hash the name and size shown in the participant list. The duration remains visible. Playlist entries still disclose their names or links to the room. Someone in the room can request a filename by selecting it, so choose folders and rooms you trust. The browser cannot stream from another viewer or open a native mpv IPC connection.

### Local folders

Drop a folder into **Media sources** or use **Choose folder**. Sorotte scans subfolders and opens matching videos locally. Scanning never adds files to the playlist. Each row shows **Saved** or **This tab**. To use a folder until the tab reloads or closes, turn off **Remember folders in this browser** before adding it.

If a subfolder is unreadable, Sorotte marks the scan incomplete and keeps the videos it could read. You can still match filenames. To match renamed files by size and duration, restore access and rescan or remove the unavailable folder.

Where supported, Sorotte saves a read-only folder reference in IndexedDB. The browser decides whether it needs permission again. Use **Allow access** to reconnect a folder, **Rescan** after adding files or **Remove** to forget the folder. A browser without reusable folder references can still scan a dropped folder. The alternative picker may ask to “Upload” the entire folder. Confirming gives the page access to those files. Sorotte keeps the scan on this device.

Brave drops last for this tab only. To remember a folder in desktop Brave, paste `brave://flags/#file-system-access-api` into the address bar, set **File System Access API** to **Enabled** and relaunch Brave. This [optional Brave flag](https://github.com/brave/brave-browser/issues/18979) lets sites ask for file access across the browser. Return to **Media sources**, check **Remember folders in this browser** and use **Choose folder**.

### Plex

When a server advertises multiple addresses, library searches give the preferred connection 300 ms to respond before trying another network. Sorotte uses the first valid reply, cancels outstanding lookups and prefers the working address until the server list is refreshed. This only affects library reads. It does not start duplicate streams or write watch history twice.

**Browse Plex** opens a sign-in flow using Plex's PIN service. After authorizing in the other tab, choose a server, then search for a movie, show or episode. For lists longer than 100 titles, use **Next page** and **Previous page** to browse the rest of the results returned by Plex. Each viewer needs their own access. Sorotte connects directly to the viewer’s Plex server over HTTPS using `*.plex.direct`. Single-part videos are supported. Server reachability, local-network permission, cross-origin access and Plex remote access policy can affect playback. Plex Relay is unsupported.

Under **Settings → Plex playback → Quality**, the default tries the original first and requests conversion from your Plex server if playback fails. Choose **Original only** to avoid conversion or request up to 720p at 4 Mbps or 1080p at 10 Mbps. The new preference applies the next time a video opens. Conversion requires a server that permits transcoding. When converting, Sorotte uses the tracks supplied by Plex and still accepts external subtitles. It skips direct reads of the original Matroska file because those requests can stop a conversion. You can also switch the current video with **Plex quality** below the player. This reopens only your stream at room time and leaves the saved preference unchanged.

**Save watch progress to Plex** is off by default. Enabling it sends playback position, duration and play, pause and stop events to the selected Plex server. This can affect Continue Watching and watched status. For a local file, Sorotte first searches that server for a matching library item. The browser and desktop use the same rules for reporting progress, seeks, stops and retrying failed reports. You can sign in or turn on progress while a video is open. If your copy finishes early, reducing **My time offset** in Settings or with `/offset` resumes reporting when playback resumes. If the room disconnects while a video is playing, the tab reports the pause to Plex. Reports are delivered in order while the tab stays open. Closing the tab can interrupt the final update.

**Stay signed in on this browser** is on by default. Turn it off on a shared computer to keep access in this tab only. Leaving a room keeps Plex connected. Reopening the same Sorotte address restores the account and asks Plex for fresh server access. If the previously selected server is missing, choose a replacement before automatic searches resume. A temporary network error leaves the saved login available for **Retry connection**. If Plex rejects the account token, sign in again.

Sorotte stores the selected server identifier and an encrypted account token with a non-extractable Web Crypto key in this site's IndexedDB. Code running on the same origin can use that key. Only save access in a trusted browser and on a trusted Sorotte site. The browser also remembers a random Plex device identifier. Server tokens and playback URLs stay in memory. Video requests to Plex include a token in the URL, so keep network traces and Plex access logs private. The Sorotte gateway and room server do not receive Plex credentials.

Use **Media sources → Manage Plex → Disconnect** to remove the saved sign-in and stop Plex playback in tabs using that login. This does not revoke the device authorization on Plex. Clearing this site's data removes both remembered folders and the saved account. Changing the host, scheme or port opens a separate set of browser settings.

## Implementation and checks

The gateway forwards one bounded text frame per protocol line, with one upstream connection per tab and a 64-connection limit. The native clients share server authentication, certificate trust and STARTTLS decisions in `sorotte-client-app`. The CLI and gateway also share the asynchronous TCP connection, TLS handshake and protocol framing. The browser cannot supply a new upstream address.

The server retains playback authority. The browser uses the Syncplay-compatible guest protocol with desktop readiness V2, playback barrier V1 and participant status V1 when offered by the server. The shared client session handles controller authentication and room changes. A reconnect pauses local playback until fresh room state arrives. Browser autoplay restrictions may require a click to resume.

Each tab runs the desktop Rust client libraries compiled to WebAssembly. `sorotte-protocol` decodes room messages. `ClientSession` in `sorotte-client-core` maintains playlist and playback revisions, projects the room clock and handles local commands and drift correction. The browser uses `ClientRuntime<DirectPlayback, QueuedRuntimeControl>` and the same `PlaybackCoordinator` as desktop. A direct player sends explicit controls to the server and applies the accepted echo. Its samples supply technical readiness, buffering and start evidence without inferring user gestures from a browser pause. The browser adapter sets its own tolerance for settling after a pause.

Both clients use `sorotte-client-core::media_resolution` for source priority and search names, `sorotte-media-match::ExactMatches` for local ranking and `sorotte-plex` for playlist references, filename matching and version selection. The web adapter requires complete Plex search results and skips automatic selection when file details conflict. Browser JavaScript handles permissions, folder enumeration, HTTP requests, WebSockets and audio and video playback. Native HTTP, SQLite, fingerprint extraction and mpv IPC stay on desktop.

## Automated verification

Run from the repository root. No preview, user sign-in or manual file selection is needed. Each browser scenario runs in a new process with disposable browser storage, a local gateway, its own room server and random loopback ports. The runner strips inherited Sorotte settings and leaves port 8090 alone.

| Goal | Command |
| --- | --- |
| Install the Wasm target, locked npm dependencies and matching headless Chromium, then test | `python scripts/verify_web.py --setup` |
| Rebuild and test the browser, shared Rust code and mpv | `python scripts/verify_web.py` |
| Check a timing regression three times in fresh rooms | `python scripts/verify_web.py --only room youtube youtube-web --repeat 3` |
| Run formatting, strict Clippy, workspace tests, local scenarios and public YouTube playback | `python scripts/verify_web.py --full --live` |
| Run just the two public streaming scenarios with build and session checks | `python scripts/verify_web.py --only live-browser live-mpv` |

Prerequisites are Python 3.11+, Node 22+ with npm, Git, the repository Rust toolchain, mpv 0.42+ and FFmpeg with libvpx, AC-3 and E-AC-3 encoders. The optional Brave check also uses libx264. On Windows the runner checks the usual mpv installation and Sorotte's managed FFmpeg and stream helper directories. Set `MPV`, `FFMPEG`, `BRAVE` or `CHROMIUM` to override executable locations. The default run includes Brave when installed. Explicitly requesting `--only brave` fails if it is missing.

### Coverage

Each isolated run builds the release Wasm player and native gateway, server and CLI. Node loads that same Wasm build to exercise playlist revisions, clock projection, trusted YouTube links, local matching, version selection and incomplete Plex results. A failed build blocks dependent tests. Use the following names with `--only`.

| Scenarios | What they check |
| --- | --- |
| `auth`, `room` | Reject foreign origins, refuse a TLS downgrade with a synthetic saved password, join a saved test server, reject stale destinations, exchange invites and chat, toggle readiness, play, seek and pause between two browser guests and real mpv, operate the room from a remote-only tab, verify private desktop offsets and Undo, Pause and completion with only mpv at its final frame, replay from both the CLI and browser, switch rooms twice in quick succession, return to a different row and reconnect after a gateway restart. |
| `mobile` | Check touch controls, narrow screens, landscape, chat, playlist, people and settings at phone and tablet sizes. |
| `ordering` | Delay replies to playback commands and room switches, change rows during slider drags, video and subtitle selection, race edits, seeks and pauses against completion, replay after repeated skips to the end, verify Undo on arrival and after accepted and rejected seeks and during a rewind from a confirmed finish, control delivery across unrelated edits, late copies, remote decisions, caption replay, same-name rejoin, use room controls after a shorter local copy ends, retry a rejected Undo, reject a stale removal and a stale positional import, preserve overlapping additions, block overlapping edits with readiness disabled, and retry a refused edit after freeing room capacity. |
| `completion` | Exercise natural completion across two browsers, the last entry, replay and repeat settings. |
| `history` | Test opt-in Plex progress, late authorization, delayed stops, resuming after an offset change and a pause during a room outage against a local fixture. |
| `controls` | Create a controlled room, reject an incorrect password, authenticate a viewer, check invite privacy and switch between visible rooms. Verify the seek step, watch history default, buffering reports and local recovery with locked room controls. |
| `folders`, `plex-login` | Scan nested folders and large drops, test permission prompts, remove and rescan, restore a folder handle and encrypted Plex login after closing the browser, retry discovery, handle expired access, opt out and sign out across tabs. |
| `playlist`, `legacy` | Late joins, edits without restarting, missing copies and retry, private local filenames, coordinated starts and observed acknowledgements, settings reload, private and stale picker choices after a playlist clear, file-only reconnects with subtitles, guest replacements and privacy changes, a remote slider drag and Undo across a host switch or withdrawal, repeated ends with a personal offset, late remote replay and legacy matching by size and duration. |
| `local-plex`, `plex`, `cross-plex` | Resolve local to Plex, Plex to a local folder, and Plex to the same or a different library. Check playlist metadata, source order, ambiguous versions, token isolation, range requests and audio. |
| `audio`, `ac3`, `brave` | Measure the Web Audio signal during playback, mute, seek and pause. The audio case distinguishes two frequencies after switching tracks and checks embedded and external text captions, rendered ASS and bitmap subtitle pixels, keeping styled captions visible through a resize, and clearing the overlays. Brave also exercises H.264 with E-AC-3 in MKV, temporary folder drops and playlist joins. |
| `youtube`, `youtube-web` | Exercise both playlist directions, isolated embeds, duplicate URLs, blocked autoplay, a late join, catch-up, denied embedding and returning to local media. These use a simulated YouTube player and a generated clip in mpv. The desktop scenario forces the first track to fail and reports the recent room revisions and both player clocks on failure. |
| `live-browser`, `live-mpv` | Stream the public Big Buck Bunny video through the official embed using Brave when available. Compare two browser clocks, then browser and mpv clocks through playback, pause, seek and resume. Desktop streaming requires a working yt-dlp and JavaScript runtime. |
| `live-stock` | Start a muted Brave window with a temporary profile and a local room. Use mpv to seek to 5:20, then the browser to seek back to 2:00. This check requires explicit selection and is excluded from `--live`. |

For a YouTube startup investigation, run `python scripts/verify_web.py --only live-mpv --repeat 5`. Compare the `startup.earlyEof` and `startup.recovered` flags in each result with the overall pass status. A recovered start can still pass playback and sync checks. Add `--yt-dlp PATH` to test a specific executable without changing the installed stream helper. The report omits signed stream URLs and extractor output.

Run `python scripts/verify_web.py --only live-mpv --long-seek` to also jump to 2 minutes during playback. This exercises media outside the opening buffer. Compare the clocks in `positions.json` and the first viewer’s player load count and completed browser transfer totals in `run.log`. A reload alone does not pass this check. Both clocks must advance together after the seek. Automated browsers may receive no playable media beyond the opening buffer, even when YouTube returns HTTP 200.

For a comparison with a normally launched browser, use `python scripts/verify_web.py --only live-stock`. This test opens a disposable Brave window with background throttling for covered windows disabled. Keep it open and on the test tab during playback. A loopback test page imports the built client and operates its controls without a browser driver. It uses the official embed and the same gateway origin checks. Each jump gets up to 60 seconds for the YouTube timestamp and displayed position to advance within 650 ms of both mpv and the projected room clock. The slider must match the latest timestamp to its 0.1 second precision. In `positions.json`, compare `raw` with `rawRoom` at iframe message receipt. `rawAge` measures milliseconds until the browser takes its snapshot. The test requests mpv’s position as soon as that snapshot arrives and records the round trip in `pairMs`. In `run.log`, `alignedAfterMs` measures elapsed time to the start of sustained agreement, excluding the subsequent observation period. Check `video`, `height`, `audio` and `channels` before and after the seek when comparing performance.

In `positions.json`, compare the server position (`room`), accepted clock (`projected`), last position sent to the embed (`dispatched`), observed browser time (`time`) and desktop time (`mpv`). A moving room with a stationary embed after dispatch points to a playback or delivery issue. An unchanged dispatch target while the embed keeps playing the old position points to a missed correction. A desktop speed above 1 during recovery indicates gradual catch-up.

For a desktop cache comparison, repeat the same `live-stock` case with `WEB_QA_READ_AHEAD=300` set for the test process. The override applies only to the current file in the disposable mpv instance. Check the effective value in `run.log` and the sampled mpv `ranges`, `seeking` and `buffer` in `positions.json`. A change in `entry` identifies a physical mpv reload. The `loads` counter tracks the browser embed separately. A larger read-ahead can make the return to 2:00 a cached seek, depending on bandwidth and the byte limit. Compare it with a default run to keep uncached seeks covered.

The local tests intercept Plex and YouTube requests and simulate the native folder chooser. They use real browser directory handles, generated media and a native CLI connected to mpv with null audio and video outputs. They do not exercise a personal Plex account, a private server, physical audio hardware or the desktop GUI. Public streaming is opt-in. Provider refusals or missing stream helpers can fail the live checks independently.

### Personal services on Windows

For a trusted hosted deployment, install the Playwright dependencies in `crates/sorotte-web` and use the public origin without a trailing slash. The hosted check runs independently of the local preview and mpv. Use a folder containing only approved episodes. The first top-level MKV, MP4 or WebM in filename order is used for playback. The folder scan includes subdirectories.

```powershell
node scripts/web-qa-profile.cjs "https://watch.example.com" "D:\QA\Approved episodes"
python scripts/verify_web.py --only live-hosted
```

To check Plex conversion, run the hosted check again with the environment variable `WEB_QA_TRANSCODE=1`. The test requests 720p conversion for the verified single-file Plex match. Use `WEB_QA_TRANSCODE=fallback` to substitute an undecodable fixture for each original video response and require automatic recovery through real Plex conversion. All modes disable watch reporting for the run and block timeline requests. Set `WEB_QA_LONG_SEEK=1` for a seek to the midpoint during the Plex-to-Plex round on an episode longer than two minutes. The test requires 1.5 seconds of continuous playback within half a second of each other.

To verify the local preview instead, use desktop-server mode at `http://127.0.0.1:8090/`. Run the normal setup once to install Playwright and build the CLI. Install Brave and mpv, or set `BRAVE` and `MPV` to their executable paths.

```powershell
node scripts/web-qa-profile.cjs "server.example:8999" "D:\QA\Approved episodes"
python scripts/verify_web.py --only live-server live-plex live-integration live-desktop
```

Replace both example arguments. Approve Plex in the separate Brave window and select the matching server in Sorotte. The window closes after a reload verifies the saved selection. To resume setup or renew an expired login, run `node scripts/web-qa-profile.cjs --hosted` for the hosted site or omit `--hosted` for the local preview. The two sites keep separate target and folder settings. An optional `WEB_QA_PLEX_MACHINE` environment variable selects a matching desktop Plex machine ID when there is no saved selection and the name is unique. The destination and folder are in `%LOCALAPPDATA%\Sorotte\WebQA\target.json`. The adjacent Brave profile holds the saved account. Treat the whole directory as private. Only use the profile with trusted builds on this origin.

| Explicit selection | Viewers and room |
| --- | --- |
| `live-hosted` | Local file to Plex, rejoin, Plex to Plex and Plex to a scanned folder in temporary rooms on the configured HTTPS site. |
| `live-server` | Two Brave tabs using local media on the configured desktop server. Exercises folder scanning, a late join, ready, play, seek, pause and rejoining at the paused position. |
| `live-plex` | Local preview room with real Plex. Adds a local episode and checks automatic Plex resolution. Uses the matching Plex metadata to browse to the episode in a fresh room, then checks local folder and same-account Plex viewers. |
| `live-integration` | Runs the Plex scenarios on the configured desktop server. |
| `live-desktop` | Local preview room with Brave and the CLI attached to headless mpv. Uses the approved folder as working directory and the local server on port 8999. Checks browser play and seek, mpv pause before and after the first seek, and repeated forward and backward seeks from paused mpv. |

Set `WEB_QA_TEXT_TRACK=1` for an original-quality Plex integration run when the chosen episode has embedded text near the beginning. The check selects the first embedded text track, verifies that the browser reads cues and switches captions off.

These cases require explicit `--only` selection. Neither the default suite nor `--live` enables them. A personal-only run uses the deployed site or running preview. Only `live-desktop` needs the existing CLI build. The report revision identifies the harness. Update the preview separately when testing a new build.

Rooms use random `Sorotte-QA-` names. Closing clients leaves the rooms. Participants and media metadata may remain visible in server logs or history. Plex playback requires a single-file episode of the same size. The harness compares the first and last 64 KiB against the local file before allowing playback, including when Plex uses a different filename. Within one run it reuses that check for the same authenticated part URL, item, version and file size. Opening the original again can interrupt an active conversion. These samples cannot establish equality of the entire file. This test restriction does not limit the account's underlying access. The harness records step labels and clock measurements, omitting screenshots, provider responses, raw exceptions and signed URLs. Audio counters verify browser decoding only. No physical speakers are tested.

### Diagnosing failures

The runner prints a unique folder under `target/web-verification/`. Its `report.json` records the Git revision, working tree status, duration, outcome and log path per step. Check `local_failures` and `live_failures` separately. Each case has a `run.log` and, where available, screenshots. Public streaming tests save clock samples in `positions.json`. The runner attempts to capture open pages on failure, keeps running independent cases and exits nonzero if any requested check failed, timed out or was blocked. Repeating a case preserves every attempt. A timeout terminates the test process tree.

For desktop window and interaction coverage, see [GUI checks](DEVELOPMENT.md#gui-checks).
