import { createPlayer, formatTime } from "./player.js";
import { createLibrary } from "./plex.js";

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
let reconnects = 0;
const library = createLibrary(openMedia, () => {
    if (player.selection?.plex) retireMedia("Disconnected from Plex.");
});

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
    el("sharePlex").hidden = !(active && player.media.plex && !playlist.length &&
        features.sharedPlaylists && features.sorottePlexPlaylistUris);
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
    note("");
    dragging = false;
    el("empty").hidden = true;
    el("transport").hidden = false;
    el("sourceBar").hidden = false;
    el("title").textContent = media.name;
    el("status").textContent = "Opening video…";
    if (player.media && connected()) send({ Set: { file: {} } });
    player.open(media);
    el("mute").textContent = player.video.muted ? "Unmute" : "Mute";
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
    el("title").textContent = "No video selected";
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
        error(message) {
            if (connected()) send({ Set: { file: {} } });
            clearMedia(message);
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
    setControls();
}

function requestRoster() {
    clearTimeout(refresh);
    refresh = setTimeout(() => { if (connected()) send({ List: null }); }, 80);
}

function showPlaylist() {
    el("items").replaceChildren();
    el("playlist").hidden = !playlist.length;
    el("waiting").textContent = playlist[selected] ? "Room selection: " + playlist[selected].name : "Choose what to watch";
    for (const [index, item] of playlist.entries()) {
        const row = document.createElement("li");
        const button = textNode("button", (index + 1) + ". " + item.name + (item.plex ? " · Plex" : ""));
        button.setAttribute("aria-current", String(index === selected));
        button.onclick = () => {
            if (index !== selected) {
                send({ Set: { playlistIndex: { index } } });
            } else if (item.plex) library.open(item.plex);
            else el("file").click();
        };
        row.append(button);
        el("items").append(row);
    }
}

function settings(set) {
    if (set.user || set.ready) requestRoster();
    const previous = playlist[selected];
    if (set.playlistChange) {
        const change = set.playlistChange;
        playlist = change.files.map((file, i) => ({
            name: String(file).split(/[\\/]/).pop().split("?")[0] || "Video",
            plex: change.sorottePlexPlaylistUris?.[i],
        }));
    }
    if (set.playlistIndex) selected = set.playlistIndex.index;
    if (set.playlistIndex || set.playlistChange) {
        const item = playlist[selected];
        if (item && player.selection && item.name !== player.selection.name &&
            (previous?.name !== item.name || previous?.plex !== item.plex)) {
            retireMedia("The room changed video. Choose your copy to continue.");
        }
        showPlaylist();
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
        reconnects = 0;
        clearTimeout(joining);
        el("roomTitle").textContent = identity.room;
        el("connection").textContent = "Connected";
        el("connection").classList.remove("offline");
        el("message").maxLength = features.maxChatMessageLength || 150;
        el("lobby").hidden = true;
        el("roomBar").hidden = el("session").hidden = false;
        history.replaceState(null, "", location.pathname + "#" + new URLSearchParams({ room: identity.room }));
        document.title = identity.room + " · Sorotte";
        send({ List: null });
        shareMedia();
        setControls();
    }
    // The initial playlist snapshot precedes Hello on the native server.
    if (!joined) {
        if (message.Set) settings(message.Set);
        return;
    }
    if (message.List) {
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
    player.suspend();
    player.unload();
    library.disconnect();
    members.clear();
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
// Only seed an empty playlist. Never rewrite someone else's list or use a
// credential-bearing Direct Play URL as an item identifier.
el("sharePlex").onclick = () => {
    const media = player.media;
    if (!connected() || !media?.plex || playlist.length) return;
    const { machine, key } = media.plex;
    if (!/^[a-zA-Z0-9_-]+$/.test(machine) || !/^\d+$/.test(key)) return;
    const hints = new URLSearchParams({ file: media.name, size: media.size, duration: Math.round(player.video.duration * 1000) });
    const uri = "plex://" + machine + "/metadata/" + key + "?" + hints;
    send({ Set: { playlistChange: { files: [media.name], sorottePlexPlaylistUris: [uri] }, playlistIndex: { index: 0 } } });
};
el("choose").onclick = el("replace").onclick = () => el("file").click();
el("file").onchange = event => {
    const file = event.target.files[0];
    if (file) openMedia({ file, name: file.name, size: file.size, url: URL.createObjectURL(file) });
    event.target.value = "";
};
for (const button of document.querySelectorAll(".plex")) button.onclick = () => library.open(playlist[selected]?.plex);
el("resume").onclick = () => player.enable();
el("toggle").onclick = toggle;
el("back").onclick = () => seek(player.video.currentTime - 10);
el("ahead").onclick = () => seek(player.video.currentTime + 10);
el("position").oninput = () => { dragging = true; };
el("position").onchange = event => { dragging = false; seek(Number(event.target.value)); };
el("mute").onclick = () => {
    player.video.muted = !player.video.muted;
    el("mute").textContent = player.video.muted ? "Unmute" : "Mute";
};
el("volume").oninput = event => {
    player.video.volume = Number(event.target.value);
    player.video.muted = false;
    el("mute").textContent = "Mute";
};
el("full").onclick = async () => {
    try {
        if (document.fullscreenElement) await document.exitFullscreen();
        else await el("stage").requestFullscreen();
    } catch { note("Fullscreen is unavailable in this browser."); }
};
document.addEventListener("keydown", event => {
    if (!joined || !player.media || el("library").open || event.altKey || event.ctrlKey || event.metaKey ||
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
