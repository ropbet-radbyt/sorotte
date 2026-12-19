import { call } from "./core.js";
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
let socket, player, identity, roomServer, joined, retry, refresh, joining, features = {};
let members = new Map(), playlist = [], selected = null, dragging = false;
// Files and authorized media URLs are local to this tab. A room entry is
// only a reference. Never use a URL sent by another viewer as a video source.
const copies = new Map();
const youtubeTitles = new Map();
let reconnects = 0;
let lookup, haveRoster = false;
const library = createLibrary(sourcesChanged, () => {
    for (const [key, copy] of copies) if (copy.plex) copies.delete(key);
    if (player?.selection?.plex) retireMedia("Disconnected from Plex.");
    sourcesChanged();
});
const folders = createFolders(sourcesChanged);

function send(message) {
    if (Array.isArray(message)) {
        for (const frame of message) send(frame);
        return;
    }
    if (message && socket?.readyState === WebSocket.OPEN) socket.send(JSON.stringify(message));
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
    for (const button of document.querySelectorAll(".youtube")) {
        button.hidden = features.sharedPlaylists === false;
        button.disabled = !connected();
    }
    el("retryYoutube").disabled = !connected();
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
    send(call("publish", { file: { name, size, duration: player.video.duration } }));
    requestRoster();
}

function openMedia(media) {
    if (!media.automatic) cancelLookup();
    note("");
    dragging = false;
    el("empty").hidden = true;
    el("transport").hidden = false;
    el("sourceBar").hidden = false;
    el("title").textContent = media.youtube ? youtubeTitles.get(media.youtube) || media.title : media.name;
    el("usingSource").textContent = media.youtube ? "YouTube · Use the room controls below the video to play, pause and seek." :
        media.plex ? "Plex" : media.folder ? "Local · " + media.folder : "Local file";
    el("status").textContent = "Opening video…";
    if (player.media && connected()) send(call("publish"));
    player.open(media);
    el("mute").textContent = player.sound.muted ? "Unmute" : "Mute";
    setControls();
}

function retireMedia(message) {
    if (player.media && connected()) send(call("publish"));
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

function requestPlayback(paused, position, seek = false, replay = false) {
    if (!connected() || !player.media || !player.target) return;
    const target = Math.max(0, Math.min(position, player.video.duration));
    send(call("transport", { paused, position: target, seek, replay }));
}

function toggle() {
    if (player.target) {
        const replay = player.video.ended;
        if (replay) requestPlayback(false, 0, true, true);
        else requestPlayback(!player.target.paused, player.video.currentTime);
    }
}

function seek(position) {
    if (player.target) requestPlayback(player.target.paused, position, true);
}

function mediaEvents() {
    return {
        title(media, text) {
            youtubeTitles.set(media.youtube, text);
            el("title").textContent = text;
            showPlaylist();
        },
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
            if (connected()) send(call("publish"));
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
    refresh = setTimeout(() => { if (connected()) send(call("list")); }, 80);
}

function loadCopy(item, copy) {
    openMedia({ ...copy, roomKey: item?.key, url: copy.file ? URL.createObjectURL(copy.file) : copy.url });
}

function addToRoom(sources) {
    if (!connected() || !sources.length) return;
    const files = sources.map(({ name, size, duration, plex }) => ({ name, size, duration, plex }));
    const { message, added, error } = call("append", { files });
    if (error) return note(error);
    if (!message) return;
    for (const [key, index] of added) copies.set(key, sources[index]);
    note("");
    send(message);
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
    send(call("select", { index }));
}

function followSelection() {
    const item = playlist[selected];
    if (!item) {
        cancelLookup();
        if (player.selection?.youtube) retireMedia("");
        return;
    }
    if (item.key === player.selection?.roomKey) return;
    // The previous clock's revision cannot authorize a seek on the new row.
    // Even the very first selection can follow a state for the empty room.
    if (player.selection || copies.has(item.key) || item.youtube) player.suspend();
    if (player.selection) retireMedia("");
    if (item.youtube) {
        openMedia({ youtube: item.youtube, title: item.name, name: item.file, roomKey: item.key });
        return;
    }
    const copy = copies.get(item.key);
    if (copy) loadCopy(item, copy);
    else {
        note("");
        resolveCurrent();
    }
}

function roomTarget() {
    const item = playlist[selected];
    if (item?.youtube) return null;
    if (!item && playlist.length) return null;
    const peers = [...members].filter(([name]) => name !== identity?.name).map(([, peer]) => peer.file);
    return roomVideo(item, peers);
}

function cancelLookup() {
    lookup?.controller.abort();
    lookup = null;
}

function sourcesChanged() {
    el("serverInfo").textContent = library.status;
    el("configurePlex").textContent = library.connected ? "Manage Plex" : "Connect Plex";
    cancelLookup();
    resolveCurrent();
}

function resolveCurrent(skipLocal = false) {
    if (!connected() || player.selection || !haveRoster) return;
    const video = roomTarget();
    const source = local => call("source", { scanning: folders.busy, local, plex: Boolean(library.server) });
    if (!video || source(false) === "wait") {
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
        let outcome = skipLocal ? {} : await folders.match(video, request.controller.signal);
        if (!current()) return;
        if (source(Boolean(outcome.copy)) === "plex") {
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
    const item = playlist[selected];
    el("retryYoutube").hidden = !item?.youtube;
    if (item?.youtube) {
        if (!player.selection) el("title").textContent = "YouTube";
        el("waiting").textContent = youtubeTitles.get(item.youtube) || item.name;
        el("sourceHint").textContent = "Retry playback here or select another video in the playlist.";
        return;
    }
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
        const title = youtubeTitles.get(item.youtube);
        const label = title ? title + " · YouTube" : item.name + (item.plex ? " · Plex" : "");
        const button = textNode("button", (index + 1) + ". " + label);
        button.setAttribute("aria-current", String(index === selected));
        button.onclick = () => {
            if (index !== selected) selectItem(index);
            else if (item.youtube) {
                if (connected() && !player.selection) followSelection();
            }
            else if (item.plex) openPlex();
            else el("file").click();
        };
        row.append(button);
        el("items").append(row);
    }
    revealSelection();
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
        el("connection").title = el("roomServer").selectedOptions[0].textContent;
        el("connection").classList.remove("offline");
        el("message").maxLength = features.maxChatMessageLength || 150;
        el("lobby").hidden = true;
        el("roomBar").hidden = el("session").hidden = false;
        revealSelection();
        const invite = new URLSearchParams({ room: identity.room });
        if (!el("serverChoice").hidden) invite.set("server", roomServer);
        history.replaceState(null, "", location.pathname + "#" + invite);
        document.title = identity.room + " · Sorotte";
        send(call("list"));
        followSelection();
        shareMedia();
        setControls();
    }
    // The shared session can accept a playlist snapshot before Hello.
    if (message.playlist) {
        playlist = message.playlist.items;
        selected = message.playlist.index;
        showPlaylist();
        if (joined) followSelection();
        setControls();
    }
    if (!joined) return;
    if (message.refresh) requestRoster();
    if (message.users) {
        haveRoster = true;
        members = new Map(Object.entries(message.users));
        roster();
    }
    if (message.reply) send(message.reply);
    if (message.playback) {
        player.receive(message.playback);
        setControls();
    }
    if (message.Chat) chat(message.Chat);
}

function connect() {
    const address = new URL("/session", location.href);
    if (roomServer !== "local") address.searchParams.set("desktop", roomServer);
    const current = new WebSocket(address);
    socket = current;
    // Allow the native TCP, STARTTLS, certificate and login deadlines to run.
    joining = setTimeout(() => current.close(), roomServer === "local" ? 10000 : 45000);
    current.onopen = () => {
        if (socket !== current) return;
        send(call("join", identity));
    };
    current.onmessage = event => {
        if (socket !== current) return;
        let events;
        try { events = call("receive", { line: event.data, now: performance.now() / 1000 }); }
        catch { current.close(); return; }
        for (const message of events) handle(message);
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
    sourcesChanged();
    members.clear();
    copies.clear();
    youtubeTitles.clear();
    el("youtubeDialog").close();
    playlist = [];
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
    el("roomServer").disabled = false;
    el("joinLabel").textContent = "Join room";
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
    roomServer = el("roomServer").value;
    el("roomServer").disabled = true;
    el("joinLabel").textContent = "Joining…";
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
        send(call("chat", { text }));
        el("message").value = "";
    }
};
el("ready").onclick = () => send(call("ready"));
el("choose").onclick = el("replace").onclick = () => el("file").click();
el("addFiles").onclick = () => el("moreFiles").click();
el("addPlex").onclick = () => library.open(null, media => addToRoom([media]));
for (const button of document.querySelectorAll(".youtube")) button.onclick = () => {
    el("youtubeError").textContent = "";
    el("youtubeUrl").value = "";
    el("youtubeDialog").showModal();
};
el("closeYoutube").onclick = () => el("youtubeDialog").close();
el("retryYoutube").onclick = () => { if (connected()) followSelection(); };
el("youtubeForm").onsubmit = event => {
    event.preventDefault();
    if (!connected()) {
        el("youtubeError").textContent = "Wait for the room to reconnect.";
        return;
    }
    const { message, error } = call("addYoutube", { url: el("youtubeUrl").value.trim() });
    if (!message) {
        el("youtubeError").textContent = error || "You cannot change this room’s playlist.";
        return;
    }
    el("youtubeDialog").close();
    note("");
    send(message);
};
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
    if (!joined || !player.media || el("library").open || el("sources").open || el("youtubeDialog").open || event.altKey || event.ctrlKey || event.metaKey ||
        event.target.closest("input,button,select,a")) return;
    if (event.key === " ") toggle();
    else if (event.key === "ArrowLeft") seek(player.video.currentTime - 10);
    else if (event.key === "ArrowRight") seek(player.video.currentTime + 10);
    else return;
    event.preventDefault();
});

async function loadServerChoice() {
    const response = await fetch("/desktop-server");
    if (!response.ok) throw Error();
    const desktop = await response.text();
    const select = el("roomServer");
    if (desktop) {
        select.prepend(new Option(desktop, desktop));
        select.value = desktop;
        el("serverChoice").hidden = false;
    }
    const invited = params.get("server");
    if (!invited) return;
    if (invited === "local" || invited === desktop) {
        select.value = invited;
    } else {
        el("serverChoice").hidden = false;
        select.prepend(new Option("Choose a server", ""));
        select.value = "";
        el("joinError").textContent = "The server in this invite is unavailable. Choose a server to join a different room.";
    }
}

try {
    player = await createPlayer(el("video"), mediaEvents());
} catch {
    el("joinError").textContent = "The browser playback module could not load. Check WebAssembly support and reload.";
}
if (player) {
    try {
        await loadServerChoice();
        el("connect").disabled = false;
    } catch {
        el("joinError").textContent = "Could not load the Sorotte server. Reload the page and try again.";
    }
}
