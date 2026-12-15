import { createPlayer, formatTime } from "./player.js";
import { createLibrary } from "./plex.js";
import { roomVideo } from "./plex-match.js";
import { createFolders } from "./folders.js";

const el = id => document.getElementById(id);
const note = text => { el("notice").textContent = text; };
const localName = () => {
    try { return localStorage.getItem("sorotte.name"); } catch { return null; }
};
const params = new URLSearchParams(location.hash.slice(1));
el("room").value = (params.get("room") || "").slice(0, 35);
el("name").value = localName() || "Guest" + Math.floor(Math.random() * 9000 + 1000);
let socket, player, identity, joined, retry, refresh, joining, features = {};
let members = new Map(), playlist = [], selected = null, dragging = false;
let playlistEpoch = null;
// Files and authorized media URLs are local to this tab. A room entry is
// only a reference. Never use a URL sent by another viewer as a video source.
const copies = new Map();
let reconnects = 0;
let lookup, haveRoster = false;
const library = createLibrary(sourcesChanged, () => {
    for (const [key, copy] of copies) if (copy.plex) copies.delete(key);
    if (player.selection?.plex) retireMedia("Disconnected from Plex.");
    sourcesChanged();
});
const folders = createFolders(sourcesChanged);

function send(message) {
    if (socket?.readyState === WebSocket.OPEN) socket.send(JSON.stringify(message));
}

function connected() {
    return joined && socket?.readyState === WebSocket.OPEN;
}

function setControls() {
    const active = connected() && Boolean(player.media);
    const ready = Boolean(members.get(identity.name)?.isReady);
    el("ready").textContent = ready ? "Ready ✓" : "Ready";
    el("ready").setAttribute("aria-pressed", String(ready));
    el("ready").disabled = !active || features.readiness === false;
    el("addPlex").hidden = !features.sorottePlexPlaylistUris;
    for (const id of ["choose", "replace", "addFiles", "addPlex"]) {
        el(id).disabled = !connected();
    }
    for (const id of ["position", "toggle", "back", "ahead"]) {
        el(id).disabled = !active || !player.target;
    }
    el("toggle").textContent = player.target?.paused === false ? "Pause" : "Play";
    el("message").disabled = !connected() || features.chat === false;
    el("chat").querySelector("button").disabled = el("message").disabled;
}

function shareMedia() {
    if (!connected() || !player.media) return;
    const { name, size } = player.media;
    send({ Set: { file: { name, size, duration: player.video.duration } } });
    requestRoster();
}

function openMedia(media) {
    if (!media.automatic) cancelLookup();
    note("");
    dragging = false;
    el("empty").hidden = true;
    el("transport").hidden = false;
    el("sourceBar").hidden = false;
    el("title").textContent = media.name;
    el("usingSource").textContent = media.plex ? "Plex" : media.folder ? "Local · " + media.folder : "Local file";
    el("status").textContent = "Opening video…";
    if (player.media && connected()) send({ Set: { file: {} } });
    player.open(media);
    el("mute").textContent = player.sound.muted ? "Unmute" : "Mute";
    setControls();
}

function retireMedia(message) {
    if (player.media && connected()) send({ Set: { file: {} } });
    player.unload();
    clearMedia(message);
}

function clearMedia(warning) {
    el("video").hidden = true;
    el("empty").hidden = false;
    el("transport").hidden = true;
    el("sourceBar").hidden = true;
    describeSelection();
    el("status").textContent = "";
    setControls();
    note(warning);
}

function requestPlayback(paused, position, seek = false) {
    if (!connected() || !player.media || !player.target) return;
    const revision = player.target.revision;
    const playstate = { position: Math.max(0, Math.min(position, player.video.duration)), paused, doSeek: seek };
    if (Number.isSafeInteger(revision) && revision > 0) playstate.sorotteTransportRevision = revision;
    send({ State: { playstate } });
}

function toggle() {
    if (player.target) {
        const replay = player.video.ended;
        requestPlayback(replay ? false : !player.target.paused, replay ? 0 : player.video.currentTime, replay);
    }
}

function seek(position) {
    if (player.target) requestPlayback(player.target.paused, position, true);
}

function mediaEvents() {
    return {
        loaded(media, video) {
            el("position").max = video.duration;
            shareMedia();
            setControls();
            el("status").textContent = "Waiting for room state";
        },
        update(video, status) {
            if (!dragging) el("position").value = video.currentTime;
            const display = formatTime(Number(el("position").value)) + " / " + formatTime(video.duration);
            if (el("clock").textContent !== display) el("clock").textContent = display;
            if (el("status").textContent !== status) el("status").textContent = status;
        },
        ended(video) {
            if (player.target && !player.target.paused && player.position() >= video.duration - 1) {
                requestPlayback(true, video.duration);
            }
        },
        blocked(value) { el("resume").hidden = !value; },
        sound(text, blocked) {
            el("audioStatus").textContent = text;
            el("enableSound").hidden = !blocked;
        },
        error(message, media) {
            if (connected()) send({ Set: { file: {} } });
            if (media.plex) {
                copies.delete(media.roomKey);
                message = "Plex found the video, but this browser could not play the original file. Check server access or try a compatible version.";
            }
            clearMedia(message);
            if (media.folder && library.server) resolveCurrent(true);
        },
        warn: note, toggle,
    };
}

function textNode(tag, text, className) {
    const node = document.createElement(tag);
    node.textContent = text;
    if (className) node.className = className;
    return node;
}

function roster() {
    el("people").replaceChildren();
    el("count").textContent = members.size;
    for (const [name, member] of members) {
        const row = document.createElement("li");
        const person = textNode("div", "", "person");
        const file = String(member.file?.name || "No video");
        const label = textNode("div", file, "detail");
        label.title = file;
        person.append(textNode("div", name + (name === identity.name ? " (you)" : "")), label);
        row.append(textNode("span", Array.from(name)[0]?.toUpperCase(), "avatar"), person,
            textNode("small", member.isReady ? "Ready" : "Not ready", member.isReady ? "yes" : ""));
        el("people").append(row);
    }
    if (!player.selection) {
        describeSelection();
        resolveCurrent();
    }
    setControls();
}

function requestRoster() {
    clearTimeout(refresh);
    refresh = setTimeout(() => { if (connected()) send({ List: null }); }, 80);
}

function roomEntry(file, plex) {
    const name = file.split(/[\\/]/).pop().split("?")[0] || "Video";
    return { file, name, plex, key: plex || file };
}

function entryForCopy(copy) {
    if (!copy.plex) return roomEntry(copy.name);
    const { machine, key } = copy.plex;
    if (!features.sorottePlexPlaylistUris || !/^[a-zA-Z0-9_-]+$/.test(machine) || !/^\d+$/.test(key)) return null;
    const hints = new URLSearchParams({ file: copy.name, size: copy.size });
    if (copy.duration > 0) hints.set("duration", Math.round(copy.duration));
    return roomEntry(copy.name, "plex://" + machine + "/metadata/" + key + "?" + hints);
}

function loadCopy(item, copy) {
    openMedia({ ...copy, roomKey: item?.key, url: copy.file ? URL.createObjectURL(copy.file) : copy.url });
}

function addToRoom(sources) {
    if (!connected() || !sources.length) return;
    const next = [...playlist];
    const additions = new Map();
    for (const copy of sources) {
        const item = entryForCopy(copy);
        if (!item) return note("This server cannot share that Plex item.");
        if (next.some(entry => entry.key === item.key)) continue;
        next.push(item);
        additions.set(item.key, copy);
    }
    if (!additions.size) return note("Those videos are already in the room playlist.");
    if (next.length > 250 || next.reduce((n, item) => n + Array.from(item.key).length, 0) > 10000) {
        return note("The room playlist is too long. Try adding fewer videos.");
    }
    for (const [key, copy] of additions) copies.set(key, copy);
    // Keep desktop entries intact, including Plex identifiers, when appending.
    // Only a new list needs an index. Resending the current index can replay it.
    const playlistChange = { files: next.map(item => item.file) };
    if (next.some(item => item.plex)) playlistChange.sorottePlexPlaylistUris = next.map(item => item.plex || null);
    const set = { playlistChange };
    if (!playlist.length) set.playlistIndex = { index: 0 };
    note("");
    send({ Set: set });
}

function useCopies(sources) {
    if (!connected() || !sources.length) return;
    if (!features.sharedPlaylists) return loadCopy(null, sources[0]);
    if (!playlist.length) return addToRoom(sources);
    const current = playlist[selected];
    // An explicit single choice can be a differently named local version.
    // A batch only binds matching filenames. Unmatched names stay private.
    if (sources.length === 1 && current) {
        copies.set(current.key, sources[0]);
    } else {
        const byName = new Map(sources.map(copy => [copy.name, copy]));
        for (const item of playlist) {
            if (byName.has(item.name)) copies.set(item.key, byName.get(item.name));
        }
    }
    if (!current) return note("Choose a row in the room playlist.");
    const copy = copies.get(current.key);
    if (!copy) return note("Choose your copy of " + current.name + " to play the room selection.");
    loadCopy(current, copy);
}

function selectItem(index) {
    if (!connected()) return;
    const playlistIndex = { index };
    // Guard the change against a concurrent edit. Sorotte resets transport
    // to paused at zero for an accepted, guarded selection.
    if (playlist[selected] && Number.isSafeInteger(playlistEpoch)) {
        playlistIndex.sorotteExpectedPlaylistIndex = selected;
        playlistIndex.sorotteExpectedPlaylistEpoch = playlistEpoch;
    }
    send({ Set: { playlistIndex } });
}

function followSelection() {
    const item = playlist[selected];
    if (!item) {
        cancelLookup();
        return;
    }
    if (item.key === player.selection?.roomKey) return;
    // The previous clock's revision cannot authorize a seek on the new row.
    // Even the very first selection can follow a state for the empty room.
    if (player.selection || copies.has(item.key)) player.suspend();
    if (player.selection) retireMedia("");
    const copy = copies.get(item.key);
    if (copy) loadCopy(item, copy);
    else {
        note("");
        resolveCurrent();
    }
}

function roomTarget() {
    const item = playlist[selected];
    if (!item && playlist.length) return null;
    const peers = [...members].filter(([name]) => name !== identity?.name).map(([, peer]) => peer.file);
    return roomVideo(item, peers);
}

function cancelLookup() {
    lookup?.controller.abort();
    lookup = null;
}

function sourcesChanged() {
    el("serverInfo").textContent = library.server ? "Connected to " + library.server + " for this tab." :
        library.connected ? "Choose a server to enable matching." :
            "When connected, the selected server receives the room filename and, if needed, its size.";
    el("configurePlex").textContent = library.connected ? "Manage Plex" : "Connect Plex";
    cancelLookup();
    resolveCurrent();
}

function resolveCurrent(skipLocal = false) {
    if (!connected() || player.selection || !haveRoster) return;
    const video = roomTarget();
    if (!video || folders.busy) {
        cancelLookup();
        if (video) el("sourceHint").textContent = "Scanning your media folders…";
        return;
    }
    // Roster refreshes can supply the byte count after the playlist snapshot.
    // Re-evaluate new evidence, but never restart a lookup for identical data.
    const signature = JSON.stringify([video.key, video.legacy, video.name, video.size, video.duration, video.conflict]);
    if (!skipLocal && lookup?.signature === signature) {
        el("sourceHint").textContent = lookup.hint;
        return;
    }
    cancelLookup();
    const request = lookup = { signature, controller: new AbortController() };
    const hint = text => { el("sourceHint").textContent = request.hint = text; };
    const current = () => lookup === request && connected() && !player.selection;
    async function match() {
        hint("Checking your media folders…");
        let outcome = skipLocal ? {} : await folders.match(video);
        if (!current()) return;
        if (!outcome.copy && library.server) {
            hint("Looking on " + library.server + "…");
            outcome = await library.find(video, request.controller.signal);
            if (!current()) return;
        }
        if (outcome.copy) {
            library.present(video, outcome);
            // Attach to this row and keep the latest room clock. Resolving a
            // copy must never submit a playlist or transport command.
            loadCopy(video, { ...outcome.copy, automatic: true });
            return;
        }
        const message = outcome.message || (outcome.ambiguous ? "Several local files match. Choose a copy." :
            folders.needsAccess ? "Allow folder access in Media sources to check for your copy." :
                "No local match. Add a folder or connect Plex in Media sources, or open a copy.");
        hint(message);
        if (library.server) library.present(video, { ...outcome, message });
    }
    match().catch(() => {
        if (current()) hint("Couldn’t check your media. Check Media sources or open a copy.");
    });
}

function openPlex() {
    if (!connected()) return;
    const item = roomTarget();
    // Browsing to change an existing local copy must not reopen it.
    library.open(player.selection ? null : item, media => {
        const current = roomTarget();
        if (!connected() || current?.key !== item?.key || current?.legacy !== item?.legacy) {
            note("The room selection changed. Open Plex again for the current video.");
            return;
        }
        // A file-only guest has no playlist to edit. Attach the match to this
        // viewer without creating a new room entry or changing the host's clock.
        if (item?.legacy) loadCopy(item, media);
        else useCopies([media]);
    });
}

function describeSelection() {
    const current = roomTarget();
    if (!player.selection) el("title").textContent = current ? "Waiting for your copy" : "No video selected";
    el("waiting").textContent = current?.name || (playlist.length ? "Choose a playlist item" : "Choose what to watch");
    el("choose").textContent = current || playlist.length ? "Open local copy" : "Open videos";
    el("empty").querySelector(".plex").textContent = current?.plex ? "Open with Plex" : current ? "Find on Plex" : "Browse Plex";
    el("sourceHint").textContent = current || playlist.length
        ? "Open your copy or find it on Plex. The room sees the file name, size and duration."
        : "Open one or more videos to start the room playlist. Everyone plays their own copy. File names, sizes and durations are shared.";
}

function revealSelection() {
    const list = el("items");
    const row = list.children[selected];
    if (row) list.scrollTop = row.offsetTop - list.offsetTop;
}

function showPlaylist() {
    el("items").replaceChildren();
    el("playlist").hidden = !playlist.length;
    el("itemCount").textContent = playlist.length;
    describeSelection();
    for (const [index, item] of playlist.entries()) {
        const row = document.createElement("li");
        const button = textNode("button", (index + 1) + ". " + item.name + (item.plex ? " · Plex" : ""));
        button.setAttribute("aria-current", String(index === selected));
        button.onclick = () => {
            if (index !== selected) selectItem(index);
            else if (item.plex) openPlex();
            else el("file").click();
        };
        row.append(button);
        el("items").append(row);
    }
    revealSelection();
}

function settings(set) {
    if (set.user || set.ready) requestRoster();
    if (set.playlistChange) {
        const change = set.playlistChange;
        playlist = change.files.map((file, i) => roomEntry(file, change.sorottePlexPlaylistUris?.[i]));
        if (!playlist.length) selected = null;
    }
    if (set.playlistIndex) selected = set.playlistIndex.index;
    if (set.playlistIndex || set.playlistChange) {
        playlistEpoch = (set.playlistIndex || set.playlistChange).sorottePlaylistEpoch;
        showPlaylist();
        if (joined) followSelection();
        setControls();
    }
}

function roomState(state) {
    const ping = state.ping;
    const reply = {};
    const stamp = performance.now() / 1000;
    if (ping) {
        reply.ping = { latencyCalculation: ping.latencyCalculation, clientLatencyCalculation: stamp };
        const rtt = stamp - ping.clientLatencyCalculation;
        if (Number.isFinite(rtt) && rtt >= 0 && rtt < 30) reply.ping.clientRtt = rtt;
    }
    if (state.ignoringOnTheFly?.server) reply.ignoringOnTheFly = { server: state.ignoringOnTheFly.server };
    // Never echo a paused/loading player as a new room command.
    if (ping || reply.ignoringOnTheFly) send({ State: reply });
    const control = state.playstate;
    if (!Number.isFinite(control?.position) || typeof control.paused !== "boolean") return;
    const delay = Math.max(0, Math.min((ping?.serverRtt || 0) / 2, 1));
    player.receive(control, delay);
    setControls();
}

function chat(message) {
    const log = el("log");
    el("hint")?.remove();
    const entry = document.createElement("p");
    entry.append(textNode("strong", message.username), textNode("span", message.message));
    log.append(entry);
    if (log.childElementCount > 150) log.firstElementChild.remove();
    log.scrollTop = log.scrollHeight;
}

function handle(message) {
    if (message.Error) {
        const error = message.Error.message || "The server rejected this request.";
        if (!joined) leave(error);
        else note(error);
        return;
    }
    if (message.Hello) {
        const hello = message.Hello;
        identity = { name: hello.username, room: hello.room.name };
        features = hello.features || {};
        joined = true;
        haveRoster = false;
        reconnects = 0;
        clearTimeout(joining);
        el("roomTitle").textContent = identity.room;
        el("connection").textContent = "Connected";
        el("connection").classList.remove("offline");
        el("message").maxLength = features.maxChatMessageLength || 150;
        el("lobby").hidden = true;
        el("roomBar").hidden = el("session").hidden = false;
        revealSelection();
        history.replaceState(null, "", location.pathname + "#" + new URLSearchParams({ room: identity.room }));
        document.title = identity.room + " · Sorotte";
        send({ List: null });
        followSelection();
        shareMedia();
        setControls();
    }
    // The initial playlist snapshot precedes Hello on the native server.
    if (!joined) {
        if (message.Set) settings(message.Set);
        return;
    }
    if (message.List) {
        haveRoster = true;
        members = new Map(Object.entries(message.List[identity.room] || {}));
        roster();
    }
    if (message.Set) settings(message.Set);
    if (message.State) roomState(message.State);
    if (message.Chat) chat(message.Chat);
}

function connect() {
    const current = new WebSocket(new URL("/session", location.href));
    socket = current;
    joining = setTimeout(() => current.close(), 10000);
    current.onopen = () => {
        if (socket !== current) return;
        send({ Hello: { username: identity.name, room: { name: identity.room }, version: "1.2.255", realversion: "1.7.5",
            features: { chat: true, readiness: true, sharedPlaylists: true, uiMode: "Web",
                sorottePlexPlaylistUris: true, sorotteLargeProtocolFramesV1: true } } });
    };
    current.onmessage = event => {
        if (socket !== current) return;
        let message;
        try { message = JSON.parse(event.data); } catch { current.close(); return; }
        handle(message);
    };
    current.onclose = () => {
        if (current !== socket) return;
        clearTimeout(joining);
        if (!joined && !reconnects) return leave("Could not join. Check the Sorotte server and try again.");
        joined = false;
        cancelLookup();
        player.suspend();
        members.clear();
        roster();
        el("connection").textContent = "Reconnecting…";
        el("connection").classList.add("offline");
        if (player.media) el("status").textContent = "Paused until the room reconnects";
        retry = setTimeout(connect, Math.min(10000, 500 * 2 ** reconnects++));
    };
}

function leave(error = "") {
    clearTimeout(retry);
    clearTimeout(joining);
    clearTimeout(refresh);
    socket?.close();
    socket = null;
    reconnects = 0;
    joined = false;
    cancelLookup();
    player.suspend();
    player.unload();
    library.disconnect();
    sourcesChanged();
    members.clear();
    copies.clear();
    playlist = [];
    playlistEpoch = null;
    selected = null;
    showPlaylist();
    clearMedia("");
    el("message").value = "";
    el("log").replaceChildren();
    const hint = textNode("p", "Messages appear here while you're in the room.");
    hint.id = "hint";
    el("log").append(hint);
    document.title = "Sorotte";
    el("lobby").hidden = false;
    el("roomBar").hidden = el("session").hidden = true;
    el("connect").disabled = false;
    el("joinError").textContent = error;
    if (!error) history.replaceState(null, "", location.pathname);
}

el("join").onsubmit = event => {
    event.preventDefault();
    const name = el("name").value.trim();
    const room = el("room").value.trim();
    if (!name || !room) {
        el("joinError").textContent = "Enter a display name and a room.";
        return;
    }
    try { localStorage.setItem("sorotte.name", name); } catch { /* Ephemeral guest. */ }
    identity = { name, room };
    el("connect").disabled = true;
    el("joinError").textContent = "";
    connect();
};
el("leave").onclick = () => leave();
el("manageSources").onclick = () => el("sources").showModal();
el("closeSources").onclick = () => el("sources").close();
el("configurePlex").onclick = () => library.open(null, null);
el("invite").onclick = async () => {
    try {
        await navigator.clipboard.writeText(location.href);
        el("invite").textContent = "Link copied";
        setTimeout(() => { el("invite").textContent = "Copy invite link"; }, 1800);
    } catch { note("Copy the address from your browser to invite someone."); }
};
el("chat").onsubmit = event => {
    event.preventDefault();
    const text = el("message").value.trim();
    if (connected() && text) {
        send({ Chat: text });
        el("message").value = "";
    }
};
el("ready").onclick = () => {
    send({ Set: { ready: { isReady: !members.get(identity.name)?.isReady, manuallyInitiated: true } } });
};
el("choose").onclick = el("replace").onclick = () => el("file").click();
el("addFiles").onclick = () => el("moreFiles").click();
el("addPlex").onclick = () => library.open(null, media => addToRoom([media]));
for (const [id, action] of [["file", useCopies], ["moreFiles", addToRoom]]) {
    el(id).onchange = event => {
        const files = Array.from(event.target.files, file => ({ file, name: file.name, size: file.size }));
        event.target.value = "";
        action(files);
    };
}
for (const button of document.querySelectorAll(".plex")) button.onclick = openPlex;
el("enableSound").onclick = () => player.sound.enable();
el("resume").onclick = () => { player.sound.enable(); player.enable(); };
el("toggle").onclick = toggle;
el("back").onclick = () => seek(player.video.currentTime - 10);
el("ahead").onclick = () => seek(player.video.currentTime + 10);
el("position").oninput = () => { dragging = true; };
el("position").onchange = event => { dragging = false; seek(Number(event.target.value)); };
el("mute").onclick = () => {
    player.sound.muted = !player.sound.muted;
    if (!player.sound.muted) player.sound.enable();
    el("mute").textContent = player.sound.muted ? "Unmute" : "Mute";
};
el("volume").oninput = event => {
    player.sound.volume = Number(event.target.value);
    player.sound.muted = false;
    player.sound.enable();
    el("mute").textContent = "Mute";
};
el("full").onclick = async () => {
    try {
        if (document.fullscreenElement) await document.exitFullscreen();
        else await el("stage").requestFullscreen();
    } catch { note("Fullscreen is unavailable in this browser."); }
};
document.addEventListener("keydown", event => {
    if (!joined || !player.media || el("library").open || el("sources").open || event.altKey || event.ctrlKey || event.metaKey ||
        event.target.closest("input,button,select,a")) return;
    if (event.key === " ") toggle();
    else if (event.key === "ArrowLeft") seek(player.video.currentTime - 10);
    else if (event.key === "ArrowRight") seek(player.video.currentTime + 10);
    else return;
    event.preventDefault();
});

try {
    player = await createPlayer(el("video"), mediaEvents());
    el("connect").disabled = false;
} catch {
    el("joinError").textContent = "The browser playback module could not load. Check WebAssembly support and reload.";
}
