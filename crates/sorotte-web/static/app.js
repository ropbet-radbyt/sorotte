import { call } from "./core.js";
import { castPanel } from "./cast.js";
import { createPlayer, formatTime } from "./player.js";
import { progress, forgetProgress } from "./plex-playback.js";
import { roomVideo } from "./plex-match.js";
import { createFolders } from "./folders.js";
import { languageCode } from "./tracks.js";

const el = id => document.getElementById(id);
let panel, castSupported = false, liveCast;
const castRequest = request => send({ Set: { sorotteCastV2: request } });
function showCastHeader(info = {}) {
    const enabled = !remote && preferences.castingEnabled !== false;
    const live = enabled && castSupported && !!info.presenter;
    el("cast").hidden = !enabled || live;
    el("cast").disabled = !castSupported;
    el("cast").title = castSupported ? "Share a window with this room" : "Casting is unavailable on this server or connection";
    const previous = liveCast;
    liveCast = live ? info : null;
    if (previous?.id !== liveCast?.id || previous?.role !== liveCast?.role) renderPeople();
    el("castLive").hidden = !live;
    if (!live) return;
    const sharing = info.role === "presenter";
    const watching = info.role === "viewer";
    const connecting = info.role && el("castSurface").dataset.live !== "yes";
    const status = connecting ? (watching ? "Connecting to " + info.presenter + "…" : "Connecting to the relay…") :
        sharing ? "You are sharing · " + info.viewerCount + " watching" :
        watching ? "Watching " + info.presenter : info.presenter + " is sharing";
    if (el("castWho").textContent !== status) el("castWho").textContent = status;
    el("castManage").hidden = !!info.role;
    el("castStop").hidden = !info.role;
    el("castStop").textContent = sharing ? "Stop sharing" : "Leave cast";
}
function discoverCast() {
    if (!panel && castSupported && !remote && preferences.castingEnabled !== false && connected()) {
        castRequest({ op: "status" });
    }
}
setInterval(discoverCast, 3000);
function closeCast() {
    if (panel) showStats(false);
    panel?.close();
    panel = null;
    el("castSurface").hidden = true;
    showCastHeader();
    discoverCast();
}
function openCast(watchId) {
    if (!connected() || !castSupported || remote || preferences.castingEnabled === false || switching) return;
    const surface = el("castSurface");
    if (panel && watchId && !liveCast?.role) {
        panel.close();
        panel = null;
    }
    showStats(false);
    surface.hidden = false;
    panel ??= castPanel(surface, castRequest, closeCast, {
        watchId, onPlayback: castPlayback,
        defaults: { resolution: preferences.castResolution, fps: preferences.castFps,
            codec: preferences.castCodec, appAudio: preferences.castAudio }
    });
    el("stage").scrollIntoView({ block: "nearest" });
}
el("castStop").onclick = closeCast;
el("castManage").onclick = () => openCast(liveCast?.id);
el("cast").onclick = () => openCast();
const note = text => { el("notice").textContent = text; };
function read(storage, key) {
    try { return JSON.parse(window[storage].getItem(key)); } catch { return null; }
}
function save(storage, key, value) {
    try {
        if (value === null) window[storage].removeItem(key);
        else window[storage].setItem(key, JSON.stringify(value));
    } catch { note("Browser storage unavailable. Changes apply until this page closes."); }
}
const preferences = read("localStorage", "sorotte.playback") || {};
const castSettings = ["castingEnabled", "castResolution", "castFps", "castCodec", "castAudio", "castKeepAspect", "castStats"];
// Carry over quality preferences saved by the old picker. Popup changes
// now apply to one session, while Settings owns the next session's defaults.
for (const [field, name] of [["castResolution","Resolution"], ["castFps","Frame rate"], ["castCodec","Codec"]]) {
    try { preferences[field] ??= localStorage.getItem("sorotte.cast." + name); } catch {}
}
preferences.castKeepAspect ??= preferences.castAspect;
// Keep source preferences separate. Migrate previous per-track choices,
// including a deliberately disabled subtitle language.
const languageDefaults = { audioLanguage: "ja", subtitleLanguage: "en", youtubeLanguage: "en", youtubeCaptions: "en" };
const languages = "ar bg ca cs da de el en es et fa fi fil fr he hi hr hu id it ja ko lt lv ms nl no pl pt ro ru sk sl sr sv ta th tr uk ur vi zh".split(" ");
const names = new Intl.DisplayNames(["en"], { type: "language" });
for (const [key, fallback] of Object.entries(languageDefaults)) {
    let legacy;
    if (key === "audioLanguage" || key === "subtitleLanguage") {
        try { legacy = localStorage.getItem("sorotte." + key); } catch { /* private tab */ }
    }
    const code = languageCode(preferences[key] ?? legacy ?? fallback);
    const select = el(key);
    if (key !== "youtubeLanguage") {
        const label = key === "subtitleLanguage" ? "Off" : key === "youtubeCaptions" ? "YouTube default" : "File default";
        select.add(new Option(label, ""));
    }
    const choices = new Set(languages);
    if (code) choices.add(code);
    for (const id of [...choices].sort((a, b) => names.of(a).localeCompare(names.of(b)))) {
        select.add(new Option(names.of(id), id));
    }
    preferences[key] = code || (key === "youtubeLanguage" ? fallback : "");
}
let defaults = {};
const settings = [...Object.keys(languageDefaults), "offset", "quorum", "timeout", "timeoutAction", "maxPause", "loopList", "loopOne", "initialReady",
    "namePrivacy", "sizePrivacy", "minUsers", "countdown", "sameNames", "recovery", ...castSettings, "notifyChat","start", "buffering", "rewind", "forward", "slow", "threshold", "rewindAt", "forwardAt", "seekStep", "restore", "rememberRooms", "quality", "history"];
function savedSetting(field) {
    const value = preferences[field.id] ?? defaults[field.id];
    if (field.type === "checkbox") return Boolean(value ?? field.defaultChecked);
    if (field.type === "number") return Number(value ?? field.defaultValue);
    return Array.from(field.options).find(option => option.value === value)?.value ?? field.options[0].value;
}
function displaySettings() {
    for (const key of settings) {
        const field = el(key);
        if (field.type === "checkbox") field.checked = savedSetting(field);
        else field.value = savedSetting(field);
    }
}
function configure() {
    // A reconnect can happen while Settings is open. Use committed values
    // without applying the draft or overwriting its fields.
    for (const [id, sign] of [["ahead", "+"], ["back", "−"]]) {
        el(id).textContent = sign + seekStep() + "s";
        el(id).setAttribute("aria-label", "Seek " + id + " " + seekStep() + " seconds");
    }
    const values = Object.fromEntries(settings.map(key => [key, savedSetting(el(key))]));
    for (const key of castSettings) delete values[key];
    call("configure", { ...values, offset: remote ? 0 : values.offset, start: values.start || null,
        rewind_at: values.rewindAt, forward_at: values.forwardAt, threshold: values.threshold || defaults.threshold });
}
function rememberSession() {
    save("sessionStorage", "sorotte.session", preferences.restore !== false && joined ?
        { ...identity, server: roomServer, remote } : null);
}
function savePreferences(changes) {
    // Each tab keeps its own live playback settings. Merge only deliberate
    // edits into shared defaults so a stale tab can't restore older choices.
    Object.assign(preferences, changes);
    save("localStorage", "sorotte.playback", { ...read("localStorage", "sorotte.playback"), ...changes });
}
const settingValue = field => field.type === "checkbox" ? field.checked : field.value;
let settingsAtOpen;
el("settingsButton").onclick = () => {
    displaySettings();
    settingsAtOpen = Object.fromEntries(settings.map(key => [key, settingValue(el(key))]));
    el("settings").showModal();
};
el("closeSettings").onclick = () => el("settings").close();
el("preferences").onsubmit = event => {
    event.preventDefault();
    const changes = {};
    for (const key of settings) {
        const value = settingValue(el(key));
        if (value !== settingsAtOpen[key]) changes[key] = value;
    }
    applyPlaybackPreferences(changes);
    rememberSession();
    updateUnread(unread);
    el("settings").close();
};
function applyPlaybackPreferences(changes) {
    const previous = { ...preferences };
    savePreferences(changes);
    if ("castingEnabled" in changes) {
        closeCast();
        discoverCast();
    }
    if (changes.rememberRooms === false) save("localStorage", recentKey, null);
    if ("rememberRooms" in changes) showRecentRooms();
    configure();
    // A local EOF stops the reporter. Either settings or /offset can bring
    // this same decoder back into range without a new loaded event.
    if (!preferences.history) { endProgress(); forgetProgress(); }
    else if (player.media && !tracking) startProgress(player.media);
    if (connected() && player.media) {
        if (previous.namePrivacy !== preferences.namePrivacy || previous.sizePrivacy !== preferences.sizePrivacy) shareMedia();
        if (Number(previous.offset ?? 0) !== Number(preferences.offset ?? 0)) player.realign();
    }
}
let legacyStart, phaseTimer, resumeCopy, awaitingRoster;
// Room edits and clock updates are separate WebSocket messages. The sender
// can receive both after the other viewers have already seen the new order.
let pendingEdit = null;
const waitingForEdit = "Waiting for the room to confirm your playlist edit.";
const params = new URLSearchParams(location.hash.slice(1));
let socket, player, identity, roomServer, joined, retry, refresh, joining, features = {};
let members = new Map(), playlist = [], selected = null, dragging = false;
// Files and authorized media URLs are local to this tab. A room entry is
// only a reference. Never use a URL sent by another viewer as a video source.
const copies = new Map();
const roomLogs = new Map();
const youtubeTitles = new Map();
// Titles are local display metadata. Matching, editing and publishing
// always use the original room key, filename and privacy policy.
function displayTitle(value) {
    if (typeof value !== "string" || /:\/\/|X-Plex-Token|^[a-z]:[\\/]|^[/\\]/i.test(value)) return "";
    return value.replace(/[\x00-\x1f\x7f]/g, " ").trim().slice(0, 256);
}
function itemTitle(item) {
    if (item.youtube) return youtubeTitles.get(item.youtube);
    const local = displayTitle(copies.get(item.key)?.title);
    if (local || !item.plex) return local;
    try { return displayTitle(new URL(item.plex).searchParams.get("title")); }
    catch { return ""; }
}
let reconnects = 0;
let lookup, tracking, haveRoster = false, preparing = false;
// A failed module fetch is cached for this document. Retry once with
// a distinct URL, then leave local playback and remote controls available.
const plex = await import("./plex.js").catch(() => import("./plex.js?retry")).catch(() => null);
const library = plex?.createLibrary(sourcesChanged, () => {
    endProgress();
    forgetProgress();
    for (const [key, copy] of copies) if (copy.plex) copies.delete(key);
    if (player?.selection?.plex) retireMedia("Disconnected from Plex.");
    sourcesChanged();
}) ?? {
    status: "Plex could not load. Reload the page to try again.",
    open() { note(this.status); },
};
if (!plex) {
    el("serverInfo").textContent = library.status;
    el("configurePlex").disabled = true;
    for (const button of document.querySelectorAll(".plex")) button.hidden = true;
}
const folders = createFolders(sourcesChanged);

let editSequence = 0, selectionGeneration = 0, switching;

function beginSwitch(room) {
    closeCast();
    // Stop all old-room effects before sending Set.room, including the
    // automatic switch returned when a controlled room is created.
    if (player.selection) send(call("publish"));
    switching = { room };
    invalidateSelection();
    legacyStart = pendingEdit = null;
    cancelLookup();
    player.suspend();
    retireMedia("");
    call("beginSwitch", { room });
    el("connection").textContent = "Switching rooms\u2026";
    el("listDialog").close();
    el("roomsDialog").close();
    setControls();
    clearTimeout(joining);
    const current = socket;
    joining = setTimeout(() => current.close(), 10000);
}

function finishSwitch() {
    if (!switching?.membership || !switching.clock ||
        (features.sharedPlaylists && !(switching.list && switching.index))) return;
    const { clock } = switching;
    switching = null;
    discoverCast();
    clearTimeout(joining);
    if (preferences.initialReady && !remote) send(call("initialReady"));
    send(call("list"));
    followSelection();
    player.receive(clock);
    setControls();
}


function send(message) {
    if (!message || socket?.readyState !== WebSocket.OPEN) return;
    const frames = Array.isArray(message) ? message : [message];
    const destination = frames.find(frame => frame.Set?.room)?.Set.room.name;
    if (destination) {
        if (!connected()) return;
        beginSwitch(destination);
    }
    // Validate the batch before sending any of it. A deletion can include
    // a separate same-row replay that must never outlive a blocked edit.
    if (pendingEdit && frames.some(m => m.Set?.playlistChange || m.Set?.playlistIndex)) return note(waitingForEdit);
    const change = frames.find(m => m.Set?.playlistChange)?.Set.playlistChange;
    const choice = frames.find(m => m.Set?.playlistIndex)?.Set.playlistIndex;
    if (!change && choice && (!choice.sorottePlaylistCompletion || !features.scopedStarts)) {
        // A second compare-and-set cannot use the previous index. Wait for
        // the accepted selection or a competing snapshot before enabling it.
        pendingEdit = { selection: true, index: choice.index, since: performance.now() };
        setControls();
    } else if (change && (features.playlistEditIds || features.playlistEcho)) {
        const id = ++editSequence;
        change.sorottePlaylistEditId = id;
        pendingEdit = { id, index: choice?.index, since: performance.now() };
        setControls();
    }
    for (const frame of frames) {
        if (switching && !(destination === switching.room && frame.Set?.room?.name === destination)
            && frame.Set?.controllerAuth?.room !== switching.room && !("List" in frame)
            && !(frame.State && !frame.State.playstate)) continue;
        socket.send(JSON.stringify(frame));
    }
}

function editFailed(reason) {
    pendingEdit = null;
    const message = ({
        stale: "The playlist or selection changed. Check the updated list and try again.",
        quota: "The server reached a saved room limit. Use an existing room or try again later.",
        controller: "Become a controller to edit this playlist.",
        invalid: "The server rejected the playlist. Check the entries and playlist size.",
        refused: "The server refused the edit. Check room permissions and saved room limits.",
    })[reason] || "The server did not confirm the edit. Check the current playlist before retrying.";
    if (el("listDialog").open) el("editMessage").textContent = message;
    note(message);
    setControls();
}

function checkEdit() {
    if (!pendingEdit) return;
    const elapsed = performance.now() - pendingEdit.since;
    if (elapsed > 8000) return editFailed();
    if (elapsed > 2500 && !pendingEdit.resync) {
        // On older servers an unchanged edit can have no clock fanout.
        // Ask for an ordered round trip and wait for the following clock.
        pendingEdit.resync = true;
        send(call("list"));
    }
}

function connected() {
    return joined && !switching && socket?.readyState === WebSocket.OPEN;
}

let rooms = [], canControl = true, remote = false;

// Remote tabs use the same server clock and transport commands as a player.
// They never open a copy or claim playback readiness.
let remoteDuration = 0;
const currentTime = () => remote ? player.position() : player.video.currentTime;
function remoteClock() {
    const duration = remoteDuration;
    setScrubRange(duration);
    if (!dragging) el("position").value = currentTime();
    el("clock").textContent = formatTime(dragging ? Number(el("position").value) : currentTime()) +
        (duration ? " / " + formatTime(duration) : "");
}
const seekStep = () => Number(preferences.seekStep) || 10;

const recentKey = "sorotte.recentRooms";
function recentRooms() {
    const entries = read("localStorage", recentKey);
    if (!Array.isArray(entries) || preferences.rememberRooms === false) return [];
    return entries.filter(entry => typeof entry?.server === "string" && typeof entry.room === "string" &&
        entry.room.trim() && [...entry.room].length <= 35 && !call("inlinePassword", { room: entry.room }));
}

function rememberRoom(room) {
    // Only confirmed joins enter history. Respect a shared device's opt-out
    // even when a different tab changed it during this connection.
    if (preferences.rememberRooms === false || read("localStorage", "sorotte.playback")?.rememberRooms === false ||
        call("inlinePassword", { room })) return;
    const previous = recentRooms().filter(entry => entry.server !== roomServer || entry.room !== room);
    save("localStorage", recentKey, [{ server: roomServer, room }, ...previous].slice(0, 24));
}

function showRecentRooms(switching = false) {
    const server = switching ? roomServer : el("roomServer").value;
    const box = el(switching ? "recentSwitch" : "recentRooms");
    const entries = recentRooms().filter(entry => entry.server === server);
    box.hidden = !entries.length;
    box.replaceChildren();
    if (box.hidden) return;
    const clear = textNode("button", "Clear", "clearRooms quiet");
    clear.type = "button";
    clear.setAttribute("aria-label", "Clear recent rooms for this server");
    clear.onclick = () => {
        const rest = recentRooms().filter(entry => entry.server !== server);
        save("localStorage", recentKey, rest.length ? rest : null);
        showRecentRooms(switching);
    };
    const heading = textNode("div", "Recent rooms", "section-title");
    heading.append(clear);
    box.append(heading);
    for (const { room } of entries.slice(0, 6)) {
        const choice = textNode("button", room, "roomChoice");
        choice.type = "button";
        choice.disabled = switching && room === identity.room;
        choice.onclick = () => {
            if (switching) return switchRoom(room);
            el("room").value = room;
            el("room").dispatchEvent(new Event("input", { bubbles: true }));
            el("room").focus();
        };
        box.append(choice);
    }
}
el("roomServer").addEventListener("change", () => showRecentRooms());

function switchRoom(room) {
    if (!connected() || !room || room === identity.room || call("inlinePassword", { room })) return;
    const reject = reason => {
        if (el("roomsDialog").open) el("switchResult").textContent = reason;
        else note(reason);
        return false;
    };
    const limit = features.maxRoomNameLength || 35;
    if ([...room].length > limit) {
        return reject("Use a room name of at most " + limit + " characters.");
    }
    const commands = call("switchRoom", { room });
    if (!commands.length) return reject("This server could not switch rooms.");
    send(commands);
    el("roomsDialog").close();
}

function showRooms() {
    el("roomList").replaceChildren();
    for (const room of rooms) {
        const button = textNode("button", room.name);
        button.append(textNode("small", (room.controlled ? "Controlled · " : "") + room.count));
        button.disabled = room.name === identity.room;
        button.onclick = () => switchRoom(room.name);
        el("roomList").append(button);
    }
    const controlled = features.controlled;
    const manage = features.managedRooms && !(controlled && canControl);
    el("controllerForm").hidden = !manage;
    el("controlSubmit").textContent = controlled ? "Become controller" : "Create controlled room";
    el("roomHint").textContent = controlled ?
        (canControl ? "You control this room." : "Only controllers can change playback or edit the playlist.") :
        manage ? "Create a separate controlled room using this room’s name. Keep the password for future visits. Anyone with the link can still watch." :
        "Anyone in this room can control playback.";
}
el("roomsButton").onclick = () => {
    el("switchName").value = "";
    el("switchResult").textContent = "";
    send(call("list"));
    showRooms();
    showRecentRooms(true);
    el("roomsDialog").showModal();
};
el("closeRooms").onclick = () => el("roomsDialog").close();
el("roomsDialog").onclose = () => { el("controllerPassword").value = ""; };
el("switchForm").onsubmit = event => {
    event.preventDefault();
    switchRoom(el("switchName").value.trim());
};
el("controllerForm").onsubmit = event => {
    event.preventDefault();
    const messages = call("control", { password: el("controllerPassword").value });
    el("controllerPassword").value = "";
    if (messages.error) {
        el("controlResult").textContent = messages.error;
        return note(messages.error);
    }
    el("controlResult").textContent = messages.length ? "Waiting for the server…" : "Controller access is unavailable.";
    send(messages);
};

function hasPlaybackSource() {
    return remote ? haveRoster && sharedFiles().length > 0 : Boolean(player.media) && !resumeCopy;
}

// The same availability check applies to buttons, keyboard and chat.
// Never defer an old command until a different video becomes available.
function playbackBlock() {
    if (!connected()) return "Wait for the room to connect and try again.";
    if (pendingEdit) return waitingForEdit;
    if (preparing) return "Wait for the coordinated start before changing playback.";
    if (!canControl) return "Only a controller can change playback in this room.";
    if (!player.target || (remote && !haveRoster) || resumeCopy) return "The room is updating. Check the video and try again.";
    if (!hasPlaybackSource()) return "Wait for a player to share a video and try again.";
    return "";
}

function setControls() {
    const active = connected() && hasPlaybackSource();
    const ready = Boolean(members.get(identity.name)?.isReady);
    el("ready").textContent = ready ? "Ready ✓" : "Ready";
    el("ready").setAttribute("aria-pressed", String(ready));
    el("ready").disabled = !active || features.readiness === false;
    const editing = !!pendingEdit;
    el("addPlex").hidden = !plex || !features.sorottePlexPlaylistUris;
    for (const button of document.querySelectorAll(".youtube")) {
        button.hidden = features.sharedPlaylists === false;
        button.disabled = editing || !connected() || !canControl;
    }
    el("editControls").disabled = editing || !canControl || !connected();
    el("listDialog").setAttribute("aria-busy", String(editing));
    el("editPending").hidden = !editing;
    el("openImport").disabled = editing || !connected() || !canControl || !features.sharedPlaylists;
    el("roomsButton").disabled = !connected();
    el("retryYoutube").disabled = !connected();
    el("rejoinPlayback").disabled = el("rejoinPlayback").dataset.reload === "true"
        ? !connected() : !active || preparing;
    for (const button of document.querySelectorAll("#choose, #replace, .plex")) {
        button.disabled = editing || !connected() || (!playlist.length && !haveRoster);
    }
    for (const id of ["addFiles", "addPlex", "manageList"]) el(id).disabled = editing || !connected() || !canControl;
    for (const button of el("items").querySelectorAll("button")) button.disabled = !connected() || editing || (!canControl && button.getAttribute("aria-current") !== "true");
    const blocked = Boolean(playbackBlock());
    if (blocked) cancelScrub();
    for (const id of ["position", "back", "ahead", "undoSeek"]) {
        el(id).disabled = blocked;
    }
    if (preparing && !remote) {
        el("toggle").textContent = ready ? "Waiting…" : "I’m ready";
        el("toggle").disabled = editing || el("ready").disabled || ready;
    } else {
        el("toggle").textContent = player.target?.paused === false ? "Pause" : "Play";
        el("toggle").disabled = blocked;
    }
    if (!connected() || !canControl || player.target?.paused !== true) el("stayPaused").hidden = true;
    el("message").disabled = !connected();
    el("chat").querySelector("button").disabled = el("message").disabled;
}

function shareMedia() {
    if (!connected() || !player.media || resumeCopy) return;
    const { name, size } = player.media;
    send(call("publish", { file: { name, size, duration: player.video.duration } }));
    requestRoster();
}

function openMedia(media, { replay = false } = {}) {
    resumeCopy = null;
    if (!media.automatic) cancelLookup();
    note("");
    cancelScrub();
    el("empty").hidden = true;
    showTransport(true);
    el("sourceBar").hidden = false;
    el("plexQualityLabel").hidden = !media.plex;
    if (media.plex) el("plexQuality").value = media.quality;
    const item = playlist[selected];
    el("title").textContent = (item && item.key === media.roomKey && itemTitle(item)) || displayTitle(media.title) || media.name;
    el("title").title = media.name;
    el("usingSource").textContent = media.youtube ? "YouTube · Use the gear for quality and audio. Use Sorotte for room playback." :
        media.plex ? (media.transcoding ? "Plex · Converting" : "Plex") : media.folder ? "Local · " + media.folder : "Local file";
    el("status").textContent = "Opening video…";
    // Reopening the same decoder after EOF does not withdraw its file.
    // A false change here would stale controls sent just after replay.
    if (!replay && player.media && connected()) {
        if (player.selection?.fileOnly) invalidateSelection({ keepListUndo: true });
        send(call("publish"));
    }
    player.open(media);
    if (media.title && !media.youtube) showPlaylist();
    el("mute").textContent = player.sound.muted ? "Unmute" : "Mute";
    setControls();
}

function retireMedia(message) {
    if (player.media && connected()) send(call("publish"));
    player.unload();
    clearMedia(message);
}

function clearMedia(warning) {
    cancelScrub();
    resumeCopy = null;
    el("video").hidden = true;
    el("empty").hidden = false;
    showTransport(false);
    el("sourceBar").hidden = true;
    el("title").removeAttribute("title");
    describeSelection();
    el("status").textContent = "";
    setControls();
    note(warning);
}

function requestPlayback(options) {
    const reason = playbackBlock();
    if (reason) {
        note(reason);
        return false;
    }
    const now = performance.now() / 1000;
    const ended = !options.seek && !remote && player.video.ended ? player.video.duration : undefined;
    const result = options.undo ? call("undoSeek", { now }) :
        call("transport", { position: 0, seek: false, relative: false, roomTime: false, ...options, ended, now });
    if (result.error) return note(result.error);
    note("");
    if (!result.queued) send(result);
}

function toggle(paused) {
    if (preparing && !remote && !paused && !el("toggle").disabled) {
        return send(call("readyToPlay"));
    }
    return requestPlayback({ paused });
}

function skip(position) {
    return requestPlayback({ position, seek: true, relative: true });
}

function endProgress() {
    tracking?.controller.abort();
    tracking?.reporter?.stop();
    tracking = null;
}
async function startProgress(media) {
    endProgress();
    if (!preferences.history || media.youtube || !library.server) return;
    const task = tracking = { controller: new AbortController(), machine: library.machine };
    try {
        const target = !media.plex && roomVideo(null, [{
            name: media.name, size: media.size, duration: player.video.duration,
        }]);
        const copy = media.plex ? media : target && (await library.find(target, task.controller.signal)).copy;
        if (task !== tracking) return;
        if (!copy || copy.plex.machine !== library.machine) return endProgress();
        task.reporter = progress(copy, message => { if (tracking === task) note(message); });
    } catch {
        if (tracking === task) endProgress();
    }
}
window.addEventListener("pagehide", endProgress);

function mediaEvents() {
    return {
        bufferingChanged() {
            if (connected()) send(call("flushPlayback"));
        },
        attach(media) {
            if (!connected()) return;
            const initiate = Boolean(legacyStart && legacyStart === media.roomKey);
            legacyStart = null;
            const target = roomTarget();
            const file = { name: target?.name || media.name, size: target?.size || media.size };
            send(call("attach", { file, key: media.roomKey, streaming: Boolean(media.plex), youtube: Boolean(media.youtube),
                initiate, now: performance.now() / 1000 }));
        },
        detach() {
            endProgress();
            if (connected()) send(call("detach"));
            el("tracks").hidden = true;
            el("seekOptions").hidden = true;
        },
        preference: key => preferences[key],
        remember: (key, code) => savePreferences({ [key]: code }),
        title(media, text) {
            const title = displayTitle(text);
            if (!title || player.selection !== media) return;
            if (media.youtube) youtubeTitles.set(media.youtube, title);
            else {
                media.title = title;
                const copy = copies.get(media.roomKey);
                if (copy && (media.file ? copy.file === media.file : copy.url === media.url)) copy.title = title;
            }
            el("title").textContent = title;
            showPlaylist();
        },
        loaded(media, video) {
            startProgress(media);
            setScrubRange(video.duration);
            shareMedia();
            setControls();
            el("status").textContent = "Waiting for room state";
        },
        update(video, status) {
            tracking?.reporter?.sample(video);
            if (!dragging) el("position").value = video.currentTime;
            const display = formatTime(Number(el("position").value)) + " / " + formatTime(video.duration);
            if (el("clock").textContent !== display) el("clock").textContent = display;
            if (el("status").textContent !== status) el("status").textContent = status;
        },
        ended(video) {
            if (video !== player.video) return;
            tracking?.reporter?.sample(video);
            endProgress();
            finishPlayback();
        },
        blocked(value) { el("resume").hidden = !value; },
        recovery(state) {
            el("localRecovery").hidden = !state;
            const button = el("rejoinPlayback");
            button.hidden = state !== "ready" && state !== "reload";
            button.dataset.reload = String(state === "reload");
            button.textContent = state === "reload" ? "Reload video" : "Sync my player";
            button.disabled = state === "reload" ? !connected() : !hasPlaybackSource() || preparing;
            el("recoveryStatus").textContent = {
                reload: "Still buffering on this device.",
                ready: "Your player is out of sync.",
                seeking: "Syncing your player…",
                unseekable: "Out of sync. Wait for seeking to become available or change your copy.",
            }[state] || "";
        },
        sound(text, blocked) {
            el("audioStatus").textContent = text;
            el("enableSound").hidden = !blocked;
        },
        error(message, media) {
            if (connected()) send(call("publish"));
            if (media.plex) {
                if (!media.transcoding && media.quality === "auto" && connected()) {
                    openMedia({ ...media, transcoding: true });
                    return;
                }
                copies.delete(media.roomKey);
                message = media.transcoding ? "Plex conversion failed. Check server access or choose Original only in Settings." :
                    "Plex found the video, but this browser could not play the original file. Check server access or try a compatible version.";
            }
            clearMedia(message);
            // Finish the failed lookup even without Plex so the reader can
            // retry the folder after the file is repaired or replaced.
            if (media.folder) resolveCurrent(true);
        },
        warn: note, toggle: () => toggle(),
    };
}

function textNode(tag, text, className) {
    const node = document.createElement(tag);
    node.textContent = text;
    if (className) node.className = className;
    return node;
}

function renderPeople() {
    el("people").replaceChildren();
    el("count").textContent = el("memberCount").textContent = members.size;
    for (const [name, member] of members) {
        const row = document.createElement("li");
        const person = textNode("div", "", "person");
        const file = String(member.file?.name || "No video");
        const label = textNode("div", file, "detail");
        label.title = file;
        person.append(textNode("div", name + (name === identity.name ? " (you)" : "") + (member.controller ? " · Controller" : "")), label);
        person.append(textNode("div", member.phase || "", "phase"));
        row.append(textNode("span", Array.from(name)[0]?.toUpperCase(), "avatar"), person,
            textNode("small", member.isReady ? "Ready" : "Not ready", member.isReady ? "yes" : ""));
        if (canControl && features.setOthers && name !== identity.name) {
            const button = textNode("button", member.isReady ? "Ready" : "Not ready", member.isReady ? "yes" : "");
            button.setAttribute("aria-label", "Mark " + name + (member.isReady ? " not ready" : " ready"));
            button.onclick = () => send(call("userReady", { name, ready: !member.isReady }));
            row.lastChild.replaceWith(button);
        }
        if (liveCast?.presenter === name) {
            const id = liveCast.id;
            const live = textNode("button", " Live", "streaming");
            live.prepend(el("cast").querySelector("svg").cloneNode(true));
            live.title = liveCast.role ? "Show live video" : "Watch " + name;
            live.setAttribute("aria-label", live.title);
            live.onclick = () => openCast(id);
            person.firstElementChild.append(live);
        }
        el("people").append(row);
    }
}
function roster() {
    renderPeople();
    if (!player.selection) {
        describeSelection();
        resolveCurrent();
    }
    setControls();
}

const phases = { loading: "Loading", prebuffering: "Buffering", rebuffering: "Buffering", seeking: "Seeking",
    readyPaused: "Paused", playing: "Playing", ended: "Ended", failed: "Playback blocked" };
function finishPlayback() {
    if (!connected() || pendingEdit || !player.media || !player.video.ended || !player.target || player.target.paused || !player.atRoomEnd()) return;
    send(call("ended", { position: player.video.duration, now: performance.now() / 1000 }));
}

function poll() {
    if (!connected()) return;
    checkEdit();
    if (remote) remoteClock();
    else finishPlayback();
    const { reply, people, gate, countdown, seek: preparation } = call("poll", { now: performance.now() / 1000 });
    send(reply);
    const choices = ["wait", "join", "cancel"];
    el("seekOptions").hidden = !choices.some(choice => preparation?.[choice]);
    for (const choice of choices) el("seek" + choice).hidden = !preparation?.[choice];
    if (preparation) el("seekHint").textContent = "Seeking to " + formatTime(preparation.target);
    const hint = gate === "preparing" ? "Waiting for viewers" :
        gate === "awaitingDecision" ? "Waiting for a start decision" :
        countdown != null ? "Starting in " + Math.max(0, countdown) + "s" : "";
    if (el("gate").textContent !== hint) el("gate").textContent = hint;
    el("stayPaused").hidden = gate !== "awaitingDecision" || !canControl || el("toggle").disabled;
    let changed = false;
    for (const [name, member] of members) {
        const state = people[name];
        const phase = phases[state?.phase] || "";
        const ready = state?.ready ?? member.isReady;
        if (phase !== member.phase || member.isReady !== ready) {
            member.phase = phase;
            member.isReady = ready;
            changed = true;
        }
    }
    if (changed) roster();
}

function requestRoster() {
    clearTimeout(refresh);
    refresh = setTimeout(() => { if (connected()) send(call("list")); }, 80);
}

function loadCopy(item, copy) {
    if (remote) return;
    const quality = preferences.quality || "auto";
    const transcoding = Boolean(copy.plex && ["720", "1080"].includes(quality));
    // A file-only copy belongs to the room and the peers sharing that
    // video, independently of the name or privacy of our own file.
    const fileOnly = playlist.length ? null : {
        room: identity.room, hosts: call("bindFile", { hosts: sharedFiles().map(([name]) => name) }),
    };
    openMedia({ ...copy, quality, transcoding, fileOnly, roomKey: item?.key,
        url: copy.file ? URL.createObjectURL(copy.file) : copy.url });
}

function addToRoom(sources) {
    if (!connected() || !sources.length) return;
    if (pendingEdit) return note(waitingForEdit);
    if (!canControl) return note("Only a controller can add videos to this room.");
    const files = sources.map(({ name, size, duration, plex }) => ({ name, size, duration, plex }));
    const { message, added, error } = call("append", { files });
    if (error) return note(error);
    if (!message) return;
    for (const [key, index] of added) copies.set(key, sources[index]);
    note("");
    send(message);
}

function useCopies(sources, { localOnly = false } = {}) {
    if (!connected() || !sources.length) return;
    if (pendingEdit) return note(waitingForEdit);
    if (!playlist.length) {
        // Never infer an empty room from an absent or ambiguous match.
        if (!haveRoster) {
            awaitingRoster = sources;
            return;
        }
        if (!sharedFiles().length && !player.selection && features.sharedPlaylists) {
            if (localOnly) return note("The room video changed. Use Add videos to start a playlist.");
            return addToRoom(sources);
        }
        const target = roomTarget();
        if (sources.length !== 1) return note("Choose one video to open as your local copy.");
        return loadCopy(target, sources[0]);
    }
    if (!features.sharedPlaylists) return loadCopy(null, sources[0]);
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
    if (pendingEdit) return note(waitingForEdit);
    const message = call("select", { index });
    send(message);
}

function followSelection(reset = false, previousIndex) {
    if (remote) return describeSelection();
    const item = playlist[selected];
    if (!item) {
        cancelLookup();
        if (player.selection && (!player.selection.fileOnly || playlist.length)) {
            player.suspend();
            retireMedia("");
        }
        return;
    }
    const sameCopy = !player.selection?.fileOnly && item.key === player.selection?.roomKey;
    if (sameCopy && !reset) return;
    // Restarting the same row creates a new playback episode, but keeps
    // this tab's open copy and caption choices. A different index can
    // point at another occurrence of the same filename.
    const replay = sameCopy && previousIndex === selected ? player.selection : null;
    // The previous clock's revision cannot authorize a seek on the new row.
    // Even the very first selection can follow a state for the empty room.
    if (player.selection || copies.has(item.key) || item.youtube) player.suspend();
    if (player.selection) retireMedia("");
    if (item.youtube) {
        openMedia({ youtube: item.youtube, title: item.name, name: item.file, roomKey: item.key });
        return;
    }
    const copy = replay ?? copies.get(item.key);
    if (copy) loadCopy(item, copy);
    else {
        note("");
        resolveCurrent();
    }
}

function sharedFiles() {
    return [...members].filter(([name, peer]) =>
        name !== identity?.name && peer.file);
}

function fileEvidence() {
    return sharedFiles().map(([name, peer]) => [name, JSON.stringify(peer.file)]);
}

function sameFileHost(binding, reconnect = false) {
    if (binding.room !== identity.room) return false;
    if (reconnect && !binding.hosts && !sharedFiles().length) return true;
    return call("sameFileHost", { reconnect });
}

function roomTarget() {
    const item = playlist[selected];
    if (item?.youtube) return null;
    if (!item && playlist.length) return null;
    return roomVideo(item, sharedFiles().map(([, peer]) => peer.file));
}

function cancelLookup() {
    lookup?.controller.abort();
    lookup = null;
}

function sourcesChanged() {
    if (tracking && tracking.machine !== library.machine) endProgress();
    if (!tracking && player?.media && preferences.history && library.server) startProgress(player.media);
    el("serverInfo").textContent = library.status;
    el("configurePlex").textContent = library.connected ? "Manage Plex" : "Connect Plex";
    cancelLookup();
    resolveCurrent();
}

function resolveCurrent(skipLocal = false) {
    if (remote || !connected() || player.selection || !haveRoster) return;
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
    const hint = (text, failed = false) => {
        el("retryMatch").hidden = !failed;
        el("sourceHint").textContent = request.hint = text;
    };
    const current = () => lookup === request && connected() && !player.selection;
    async function match() {
        hint("Checking your media folders…");
        let outcome = skipLocal ? {} : await folders.match(video, request.controller.signal);
        if (!current()) return;
        const localReason = skipLocal ? "The local copy couldn’t play." :
            folders.needsAccess ? "Allow folder access in Media sources to check all your folders." :
            outcome.ambiguous ? "Several local copies match. Choose one to play." :
            outcome.message || (video.conflict ? "Viewers have different copies. Check the file size." :
                folders.count ? "No exact match in your scanned folders." : "No local folders configured.");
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
        const next = plex ? "Open a copy, add a folder or connect Plex in Media sources." :
            "Open a copy or add a folder. " + library.status;
        const message = localReason + " " + (library.server && outcome.message ? outcome.message : next);
        hint(message, true);
        if (library.server) library.present(video, { ...outcome, message });
    }
    match().catch(() => {
        if (current()) hint("Couldn’t check your media. Check Media sources or open a copy.", true);
    });
}

// A file-only host can leave or change videos without a playlist event.
function copySelection(item) {
    const owner = identity, generation = selectionGeneration;
    // File and Plex pickers may complete after every publisher has left.
    // Only a gesture begun in a known empty room may start a playlist.
    if (!playlist.length && !haveRoster) return () => false;
    const evidence = playlist.length ? null : JSON.stringify(fileEvidence());
    return () => {
        const current = roomTarget();
        return connected() && owner === identity && generation === selectionGeneration &&
            (evidence === null || evidence === JSON.stringify(fileEvidence())) &&
            current?.key === item?.key && current?.legacy === item?.legacy;
    };
}

function openPlex() {
    if (!connected()) return;
    const item = roomTarget();
    const stillCurrent = copySelection(item);
    // Browsing to change an existing local copy must not reopen it.
    library.open(player.selection ? null : item, media => {
        if (!stillCurrent()) return note("The room selection changed. Open Plex again for the current video.");
        useCopies([media]);
    });
}

function describeSelection() {
    const item = playlist[selected];
    if (remote) {
        el("title").textContent = "Room remote";
        el("waiting").textContent = (item && itemTitle(item)) || item?.name || [...members.values()].find(m => m.file)?.file.name || "Waiting for a player";
        el("sourceHint").textContent = canControl ? "Control playback on devices in this room. This tab won’t play media." :
            "Open Rooms to become a controller.";
        showTransport(true);
        remoteClock();
        return;
    }
    el("retryYoutube").hidden = !item?.youtube;
    if (item?.youtube) el("retryMatch").hidden = true;
    if (item?.youtube) {
        if (!player.selection) el("title").textContent = "YouTube";
        el("waiting").textContent = youtubeTitles.get(item.youtube) || item.name;
        el("sourceHint").textContent = "Retry playback here or select another video in the playlist.";
        return;
    }
    const current = roomTarget();
    if (!current) el("retryMatch").hidden = true;
    const fileOnly = !playlist.length && sharedFiles().length > 0;
    if (!player.selection) el("title").textContent = current || fileOnly ? "Waiting for your copy" : "No video selected";
    el("waiting").textContent = current?.name || (playlist.length ? "Choose a playlist item" :
        fileOnly ? "Choose your copy of the room video" : "Choose what to watch");
    el("choose").textContent = fileOnly || playlist.length ? "Open local copy" : "Open videos";
    el("empty").querySelector(".plex").textContent = current?.plex ? "Open with Plex" : current ? "Find on Plex" : "Browse Plex";
    el("sourceHint").textContent = fileOnly || playlist.length
        ? (plex ? "Open your copy or find it on Plex." : "Open your copy.") + " Adjust what you share in Settings."
        : "Everyone plays their own copy. Add videos to share their names in the room playlist.";
}

function revealSelection() {
    const list = el("items");
    const row = list.children[selected];
    if (row) list.scrollTop = row.offsetTop - list.offsetTop;
}

function showPlaylist() {
    el("items").replaceChildren();
    el("playlist").hidden = !playlist.length;
    el("itemCount").textContent = el("queueCount").textContent = playlist.length;
    describeSelection();
    for (const [index, item] of playlist.entries()) {
        const row = document.createElement("li");
        const title = itemTitle(item);
        const label = (title || item.name) + (title && item.youtube ? " · YouTube" : item.plex ? " · Plex" : "");
        const button = textNode("button", (index + 1) + ". " + label);
        button.setAttribute("aria-current", String(index === selected));
        if (title) button.title = item.name;
        button.onclick = () => {
            if (index !== selected) selectItem(index);
            else if (remote) return;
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
    if (el("listDialog").open) showEditor();
}
function editList(op, data) {
    if (!connected()) return;
    if (pendingEdit) return note(waitingForEdit);
    const messages = call(op, data);
    el("editMessage").textContent = messages.length ? "" : "No edit available for this playlist.";
    send(messages);
}
function showEditor() {
    const rows = el("editRows");
    rows.replaceChildren();
    el("clearList").disabled = !playlist.length;
    for (const [index, item] of playlist.entries()) {
        const row = document.createElement("li");
        row.setAttribute("aria-current", String(index === selected));
        const name = itemTitle(item) || item.name;
        row.append(textNode("span", (index + 1) + ". " + name));
        for (const [label, direction] of [["↑", -1], ["↓", 1], ["Remove", 0]]) {
            const button = textNode("button", label);
            const to = index + direction;
            button.disabled = to < 0 || to >= playlist.length;
            button.setAttribute("aria-label", direction ? "Move " + name + (direction < 0 ? " up" : " down") : "Remove " + name);
            button.onclick = () => editList(direction ? "move" : "delete", { index, to });
            row.append(button);
        }
        rows.append(row);
    }
}
let editorSession = 0;
el("manageList").onclick = () => {
    editorSession++;
    el("editMessage").textContent = "";
    showEditor();
    el("listDialog").showModal();
};
el("openImport").onclick = () => el("manageList").click();
el("clearList").onclick = () => { if (confirm("Remove all videos from the room playlist?")) editList("clear"); };
el("undoList").onclick = () => editList("undo");
el("shuffleAll").onclick = () => editList("shuffle", { all: true });
el("shuffleNext").onclick = () => editList("shuffle", { all: false });
let importRequest;
function importContext() {
    return { editor: editorSession, owner: identity, generation: selectionGeneration, next: el("insertNext").checked };
}
el("listFile").onclick = () => { importRequest = importContext(); };
el("listFile").oncancel = () => { importRequest = null; };
el("importList").onclick = () => el("listFile").click();
el("listFile").onchange = async event => {
    const file = event.target.files[0];
    event.target.value = "";
    if (!file) return;
    const { editor, owner, generation, next } = importRequest ?? importContext();
    importRequest = null;
    // The same room and dialog can be open again by the time a slow read finishes.
    const current = () => editor === editorSession && el("listDialog").open &&
        owner === identity && connected() && canControl;
    try {
        if (file.size > 512 * 1024) throw Error();
        const text = await file.text();
        if (!current()) return;
        if (pendingEdit) return note(waitingForEdit);
        if (next && generation !== selectionGeneration) return editFailed("stale");
        const result = call("import", { text, m3u: /[.]m3u8?$/i.test(file.name), next });
        el("editMessage").textContent = result.error || (result.message ? "" : "Unable to import that list.");
        send(result.message);
    } catch {
        if (current()) el("editMessage").textContent = "Choose a readable text playlist smaller than 512 KB.";
    }
};
el("closeList").onclick = () => el("listDialog").close();
el("retryMatch").onclick = () => { cancelLookup(); resolveCurrent(); };

const panels = el("panels");
const compact = matchMedia("(max-width: 930px)");
let unread = 0;
function updateUnread(count) {
    unread = count;
    el("unread").textContent = count && preferences.notifyChat !== false ? String(count) : "";
    if (identity && joined) document.title = (el("unread").textContent ? "(" + count + ") " : "") + identity.room + " · Sorotte";
}
function choosePanel(panel) {
    panels.parentNode.dataset.panel = panel;
    for (const button of panels.children) button.setAttribute("aria-pressed", String(button.dataset.panel === panel));
    if (panel === "messages" || !compact.matches) {
        updateUnread(0);
        el("log").scrollTop = el("log").scrollHeight;
    }
    if (panel === "queue") revealSelection();
}
for (const button of panels.children) button.onclick = () => choosePanel(button.dataset.panel);
compact.addEventListener("change", () => choosePanel(panels.parentNode.dataset.panel));
function chatVisible() {
    return !document.hidden && (!compact.matches || panels.parentNode.dataset.panel === "messages");
}
function atChatEnd(log) {
    return log.scrollHeight - log.clientHeight - log.scrollTop <= 1;
}
function markChatRead() {
    if (unread && chatVisible() && atChatEnd(el("log"))) updateUnread(0);
}
document.addEventListener("visibilitychange", markChatRead);
el("log").addEventListener("scroll", markChatRead);
function chat(message, local = false) {
    const log = el("log");
    const own = local || message.username === identity.name;
    const follow = own || atChatEnd(log);
    if (!own && (!chatVisible() || !follow)) updateUnread(unread + 1);
    el("hint")?.remove();
    const entry = document.createElement("p");
    entry.append(textNode("strong", message.username), textNode("span", message.message));
    log.append(entry);
    if (log.childElementCount > 150) log.firstElementChild.remove();
    if (follow) log.scrollTop = log.scrollHeight;
}

function handle(message) {
    if (typeof message.preparing === "boolean") {
        preparing = message.preparing;
        if (joined) setControls();
    }
    if (message.unsafeRoom) return leave("The server did not confirm the requested controlled room. Please rejoin.");
    if (message.Error && switching) {
        // Rejoin the last confirmed room to recover a fresh snapshot.
        socket.close();
        return;
    }
    if (message.reidentify?.some(frame => frame.Set?.room)) {
        send(message.reidentify);
        return;
    }
    if (message.membership && switching) switching.membership = true;
    if (message.Error) {
        pendingEdit = null;
        if (joined) setControls();
        legacyStart = null;
        const error = message.Error.message || "The server rejected this request.";
        if (el("listDialog").open) el("editMessage").textContent = error;
        if (!joined) leave(error);
        else note(error);
        return;
    }
    if (message.Hello) {
        pendingEdit = null;
        if (message.switched) {
            cancelLookup();
            copies.clear();
            player.suspend();
            retireMedia("");
            legacyStart = null;
            selected = null;
            playlist = [];
            members.clear();
            el("message").value = "";
            roomLogs.set(identity.room, Array.from(el("log").children));
            el("log").replaceChildren(...(roomLogs.get(message.Hello.room.name) || []));
            if (roomLogs.size > 12) roomLogs.delete(roomLogs.keys().next().value);
            el("roomsDialog").close();
            el("listDialog").close();
            showPlaylist();
        }
        const hello = message.Hello;
        const resuming = reconnects > 0 && !message.switched && identity?.room === hello.room.name;
        identity = { name: hello.username, room: hello.room.name };
        rememberRoom(identity.room);
        features = hello.features || {};
        const commandsOnly = features.chat === false;
        el("message").placeholder = commandsOnly ? "Commands only · /help" : "Message or /help";
        el("message").setAttribute("aria-label", commandsOnly ? "Command" : "Chat message");
        el("chat").querySelector("button").setAttribute("aria-label", commandsOnly ? "Run command" : "Send message");
        canControl = !features.controlled;
        send(message.reidentify);
        joined = true;
        if (!switching && !reconnects && preferences.initialReady && !remote) send(call("initialReady"));
        rememberSession();
        clearInterval(phaseTimer);
        phaseTimer = setInterval(poll, 200);
        haveRoster = false;
        reconnects = 0;
        if (!switching) clearTimeout(joining);
        el("roomTitle").textContent = identity.room;
        showCastHeader();
        discoverCast();
        // Selecting a panel also scrolls chat and marks it read on desktop.
        // A transport reconnect should leave the reader where they were.
        updateUnread(resuming ? unread : 0);
        if (!resuming) choosePanel("queue");
        el("connection").textContent = "Connected";
        el("connection").title = el("roomServer").selectedOptions[0].textContent;
        el("connection").classList.remove("offline");
        el("lobby").hidden = true;
        el("roomBar").hidden = el("session").hidden = false;
        revealSelection();
        refreshInvite();
        send(call("list"));
        if (switching) {
            setControls();
            return;
        }
        if (player.selection?.fileOnly && !playlist.length) resumeCopy = {};
        else if (player.selection && player.selection.roomKey === playlist[selected]?.key) mediaEvents().attach(player.selection);
        followSelection();
        shareMedia();
        setControls();
    }
    // The shared session can accept a playlist snapshot before Hello.
    if (message.playlist) {
        const legacyAccepted = message.playlist.legacyEcho && pendingEdit?.index === message.playlist.index;
        if (pendingEdit) {
            if (pendingEdit.selection) {
                if (message.indexSnapshot || message.listSnapshot) pendingEdit = null;
            } else if (message.editId === pendingEdit.id) {
                if (message.editRejected) editFailed(message.editRejected);
                else pendingEdit.confirmed = true;
            } else if (!features.playlistEditIds && message.editId == null && message.editAck) {
                pendingEdit.confirmed = true;
            } else if (!features.playlistEditIds && message.editId == null && message.editSnapshot && !message.editAck &&
                !message.playlist.items.length && !playlist.length) {
                // Legacy quota refusal returns the still-empty room snapshot.
                editFailed("refused");
            }
        }
        const previousIndex = selected;
        const previous = playlist[previousIndex];
        // A retained row may move when another item is deleted.
        if (message.playlist.reset || previous?.key !== message.playlist.items[message.playlist.index]?.key) {
            invalidateSelection();
        }
        el("undoList").disabled = !message.playlist.canUndo;
        if (playlist.length && !message.playlist.items.length) {
            // Wait for the post-clear roster before deciding that a pick
            // should start a playlist. The same host may reopen the same file.
            haveRoster = false;
            requestRoster();
        }
        playlist = message.playlist.items;
        selected = message.playlist.index;
        if (message.playlist.reset || previous?.key !== playlist[selected]?.key) legacyStart = null;
        if (legacyAccepted) legacyStart = playlist[selected]?.key;
        showPlaylist();
        if (connected()) followSelection(message.playlist.reset, previousIndex);
        if (switching && message.indexSnapshot) switching.index = true;
        if (switching && message.listSnapshot) switching.list = true;
        setControls();
    }
    if (!joined) return;
    if (typeof message.authorized === "boolean") {
        canControl = message.authorized;
        if (!canControl) pendingEdit = null;
        el("controlResult").textContent = canControl ? "" : "Incorrect controller password.";
        if (canControl) el("roomsDialog").close();
        note(canControl ? "You control this room." : "Incorrect controller password.");
        setControls();
    }
    if (message.rooms) {
        if (pendingEdit?.resync) pendingEdit.resynced = true;
        rooms = message.rooms;
        canControl = message.canControl !== false;
        if (!canControl) pendingEdit = null;
        if (el("roomsDialog").open) showRooms();
    }
    if (message.refresh) requestRoster();
    if (message.filePublished && !sharedFiles().length) {
        haveRoster = false;
        setControls();
    }
    if (message.fileChanged) {
        // Set.user can precede List. Fence the gesture and pending pickers
        // immediately, then resolve against the fresh roster.
        haveRoster = false;
        invalidateSelection({ keepListUndo: true });
        cancelLookup();
        if (player.selection?.fileOnly) retireMedia("");
    }
    if (message.users) {
        haveRoster = true;
        members = new Map(Object.entries(message.users));
        remoteDuration = message.duration || 0;
        if (remote) setScrubRange(remoteDuration);
        const binding = player.selection?.fileOnly;
        if (binding && !resumeCopy && !sameFileHost(binding) && sharedFiles().length) retireMedia("");
        if (awaitingRoster) {
            const sources = awaitingRoster;
            awaitingRoster = null;
            // A pick made without a confirmed roster cannot authorize
            // disclosing a name, even if every publisher has since left.
            useCopies(sources, { localOnly: true });
        }
        roster();
    }
    if (message.reply) send(message.reply);
    if (switching) {
        if (message.playback) switching.clock = message.playback;
        finishSwitch();
        return;
    }
    // Either snapshot may arrive first. Do not publish the old private
    // copy, or start its clock, until we know it still belongs here.
    if (resumeCopy) {
        if (message.playback) resumeCopy.clock = message.playback;
        if (haveRoster && resumeCopy.clock) {
            message.playback = resumeCopy.clock;
            resumeCopy = null;
            if (sameFileHost(player.selection.fileOnly, true)) {
                mediaEvents().attach(player.selection);
                shareMedia();
            } else {
                retireMedia("");
                resolveCurrent();
            }
        } else if (message.playback) return;
    }
    if (message.playback) {
        if (!message.playback.paused || message.playback.position !== 0 || message.playback.doSeek) legacyStart = null;
        if (pendingEdit?.confirmed) pendingEdit = null;
        else if (pendingEdit?.resynced) editFailed();
        // A terminal player cannot acknowledge a new seek. Start a fresh
        // attachment only once the room has actually accepted the replay.
        if (player.media && player.video.ended && (message.playback.doSeek || message.playback.paused) &&
            !player.atRoomEnd() && player.position() < player.video.duration - 0.05) {
            const media = player.media;
            player.suspend();
            openMedia({ ...media, url: media.file ? URL.createObjectURL(media.file) : media.url }, { replay: true });
        }
        player.receive(message.playback);
        setControls();
    }
    if (message.waitingForMedia) note("The room is paused while a player waits for the YouTube video. Press Play again when everyone has loaded it.");
    else if (message.transportRejected) note("The room changed before your control could apply. Check the video and try again.");
    if (message.Chat) chat(message.Chat);
}

function connect() {
    const address = new URL("/session", location.href);
    if (roomServer !== "local" && roomServer !== "hosted") address.searchParams.set("desktop", roomServer);
    const current = new WebSocket(address);
    socket = current;
    // Allow the native TCP, STARTTLS, certificate and login deadlines to run.
    joining = setTimeout(() => current.close(), roomServer === "local" ? 10000 : 45000);
    current.onopen = () => {
        if (socket !== current) return;
        send(call("join", { ...identity, remote, reconnect: reconnects > 0 }));
        configure();
    };
    current.onmessage = event => {
        if (socket !== current) return;
        let events;
        try {
            if (event.data.includes('"sorotteCastV2"')) {
                const frame = JSON.parse(event.data);
                if (frame.Hello) castSupported = frame.Hello.features?.sorotteCastV2 === true;
                if (frame.Set?.sorotteCastV2 && Object.keys(frame.Set).length === 1) {
                    const reply = frame.Set.sorotteCastV2;
                    if (switching || (reply.room && reply.room !== identity.room)) return;
                    if (reply.status) {
                        if (!panel) showCastHeader(reply);
                    } else if (panel) {
                        panel.receive(reply);
                        if (panel) showCastHeader(reply);
                    } else if (reply.role) {
                        castRequest({ op: "leave", id: reply.id });
                    }
                    return;
                }
            }
            events = call("receive", { line: event.data, now: performance.now() / 1000 });
        }
        catch { current.close(); return; }
        for (const message of events) handle(message);
    };
    current.onclose = () => {
        if (current !== socket) return;
        closeCast();
        castSupported = false;
        el("cast").hidden = true;
        clearTimeout(joining);
        if (!joined && !reconnects) return leave("Could not join. Check the Sorotte server and try again.");
        const suspended = joined && player.media;
        invalidateSelection();
        switching = null;
        joined = false;
        pendingEdit = null;
        clearInterval(phaseTimer);
        legacyStart = null;
        playlist = [];
        selected = null;
        haveRoster = false;
        showPlaylist();
        cancelLookup();
        player.suspend();
        // Suspension stops the observation timer. Queue the final paused
        // sample on the same Plex timeline before any reconnect or leave.
        if (suspended) tracking?.reporter?.pause(player.video);
        members.clear();
        roster();
        el("connection").textContent = "Reconnecting…";
        el("connection").classList.add("offline");
        if (player.media) el("status").textContent = "Paused until the room reconnects";
        const delay = call("retry", { attempt: ++reconnects });
        if (delay == null) return leave("Couldn’t reconnect. Check the server and join again.");
        retry = setTimeout(connect, delay * 1000);
    };
}

function leave(error = "") {
    closeCast();
    castSupported = false;
    el("cast").hidden = true;
    theater(false);
    if (document.fullscreenElement === stage) document.exitFullscreen().catch(() => {});
    showFullscreen(false);
    clearTimeout(retry);
    clearTimeout(joining);
    clearTimeout(refresh);
    socket?.close();
    socket = null;
    reconnects = 0;
    switching = null;
    joined = false;
    pendingEdit = null;
    clearInterval(phaseTimer);
    legacyStart = null;
    rememberSession();
    el("listDialog").close();
    el("roomsDialog").close();
    el("controlResult").textContent = "";
    invalidateSelection();
    remote = false;
    el("session").classList.remove("remote");
    el("position").hidden = false;
    rooms = [];
    canControl = true;
    cancelLookup();
    player.suspend();
    player.unload();
    sourcesChanged();
    members.clear();
    roomLogs.clear();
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
    showRecentRooms();
    el("joinLabel").textContent = "Join room";
    el("connect").disabled = false;
    el("joinError").textContent = error;
    if (!error) history.replaceState(null, "", location.pathname);
}

el("remoteOnly").onchange = () => { el("remoteHint").hidden = !el("remoteOnly").checked; };
el("join").onsubmit = event => {
    event.preventDefault();
    if (el("connect").disabled) return;
    const name = el("name").value.trim();
    const room = el("room").value.trim();
    if ([...name].length > 16) {
        el("joinError").textContent = "Use a display name of at most 16 characters.";
        return;
    }
    if (call("inlinePassword", { room })) {
        el("joinError").textContent = "Enter only the room name. Use Rooms after joining to enter a controller password.";
        return;
    }
    if ([...room].length > 35) {
        el("joinError").textContent = "Use a room name of at most 35 characters.";
        return;
    }
    if (!name || !room) {
        el("joinError").textContent = "Enter a display name and a room.";
        return;
    }
    try { localStorage.setItem("sorotte.name", name); } catch { /* Ephemeral guest. */ }
    remote = el("remoteOnly").checked;
    el("session").classList.toggle("remote", remote);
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
function refreshInvite() {
    const invite = new URLSearchParams({ room: identity.room });
    if (!el("serverChoice").hidden) invite.set("server", roomServer);
    const link = location.origin + location.pathname + "#" + invite;
    if (location.href !== link) history.replaceState(null, "", link);
    return link;
}

el("invite").onclick = async () => {
    // The fragment can change without a new join. Keep the address bar
    // fallback and the clipboard tied to the same confirmed membership.
    const link = refreshInvite();
    try {
        await navigator.clipboard.writeText(link);
        el("invite").textContent = "Link copied";
        setTimeout(() => { el("invite").textContent = "Copy invite link"; }, 1800);
    } catch { note("Copy the address from your browser to invite someone."); }
};
function decideSeek(choice) {
    if (!player.media || !connected()) return;
    call("seekDecision", {choice, now: performance.now() / 1000});
    player.drain();
}
for (const choice of ["wait", "join", "cancel"]) el("seek" + choice).onclick = () => decideSeek(choice);

function command(text) {
    const action = call("command", {text, editing: Boolean(pendingEdit), now: performance.now() / 1000});
    if (action.waiting) return note(waitingForEdit);
    if (action.undoSeek) return requestPlayback({ undo: true });
    if (action.error) {
        note(action.error);
        return false;
    }
    if (action.help) {
        chat({ username: "Commands · only you", message: "/play, /pause, /seek 1:30, /seek +10, /undo, /offset 2, /toggle, /list, /room NAME, /playlist, /select 2, /next, /delete 2, /undoplaylist, /shuffleremainingplaylist, /shuffleentireplaylist, /queue YOUTUBE_LINK. Start with // to send a slash." }, true);
        return;
    }
    if (action.panel) choosePanel(action.panel);
    if (action.rooms) el("roomsButton").click();
    if (action.room) return switchRoom(action.room);
    if (action.decision) decideSeek(action.decision);
    if (action.toggle || action.pause != null) return toggle(action.pause);
    if (action.seek != null) return requestPlayback({ position: action.seek, seek: true, roomTime: true });
    if (action.relative != null) return skip(action.relative);
    if (action.offset != null) {
        if (remote || Math.abs(action.offset) > 600) return note("Use an offset between −600 and 600 seconds on a player.");
        applyPlaybackPreferences({ offset: String(action.offset) });
        note("Personal offset " + action.offset + " s");
    }
    if (action.reply !== undefined) {
        if (!action.reply || (Array.isArray(action.reply) && !action.reply.length)) return note("This command isn’t available right now.");
        send(action.reply);
    }
}
el("chat").onsubmit = event => {
    event.preventDefault();
    const text = el("message").value.trim();
    if (connected() && text) {
        if (text.startsWith("/") && !text.startsWith("//")) {
            if (command(text.slice(1)) === false) return;
        } else {
            const message = text.startsWith("//") ? text.slice(1) : text;
            const reply = call("chat", { text: message });
            if (reply?.error) return note(reply.error);
            send(reply);
        }
        el("message").value = "";
    }
};
el("ready").onclick = () => send(call("ready"));
el("choose").onclick = el("replace").onclick = () => el("file").click();
el("addFiles").onclick = () => el("moreFiles").click();
el("addPlex").onclick = () => {
    const owner = identity;
    library.open(null, media => { if (owner === identity) addToRoom([media]); });
};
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
    if (pendingEdit) {
        el("youtubeError").textContent = waitingForEdit;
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
    let stillCurrent;
    el(id).onclick = () => {
        const owner = identity;
        stillCurrent = id === "file" ? copySelection(roomTarget()) : () => owner === identity;
    };
    el(id).onchange = event => {
        const files = Array.from(event.target.files, file => ({ file, name: file.name, size: file.size }));
        event.target.value = "";
        const stale = stillCurrent && !stillCurrent();
        stillCurrent = null;
        if (stale) return note("The selection changed. Choose a copy for the current video.");
        action(files);
    };
}
for (const button of document.querySelectorAll(".plex")) button.onclick = openPlex;
el("plexQuality").replaceChildren(...Array.from(el("quality").options, option => option.cloneNode(true)));
el("plexQuality").onchange = () => {
    const media = player.selection;
    if (!media?.plex || !connected()) return;
    const quality = el("plexQuality").value;
    openMedia({ ...media, quality, transcoding: ["720", "1080"].includes(quality) }, { replay: true });
};
el("trackOptions").onclick = () => {
    const button = el("trackOptions");
    button.setAttribute("aria-expanded", String(button.getAttribute("aria-expanded") !== "true"));
};
el("enableSound").onclick = () => player.sound.enable();
el("resume").onclick = () => { player.sound.enable(); player.enable(); };
el("rejoinPlayback").onclick = () => {
    if (connected() && ((!preparing && !resumeCopy) || el("rejoinPlayback").dataset.reload === "true")) player.rejoin();
};
el("toggle").onclick = () => toggle();
el("stayPaused").onclick = () => toggle(true);
el("undoSeek").onclick = () => requestPlayback({ undo: true });
el("back").onclick = () => skip(-seekStep());
el("ahead").onclick = () => skip(seekStep());
const scrubber = el("position");
// A focused range can emit change synchronously on hide or disable.
// Invalidate its preview first, and ignore the whole remaining gesture
// (even if the old bounds return before the pointer is released).
const heldControls = new Map();
let scrubState = "idle";
function cancelScrub() {
    // Keyboard ranges commit each step, going idle between repeats.
    for (const [key, held] of heldControls) {
        if (held.slider) heldControls.delete(key);
    }
    if (scrubState !== "active") return;
    scrubState = "cancelled";
    dragging = false;
    scrubber.value = currentTime();
}
function setScrubRange(duration) {
    const max = duration || 1;
    if (scrubber.hidden === !duration && Number(scrubber.max) === max) return;
    cancelScrub();
    scrubber.hidden = !duration;
    scrubber.max = max;
}
function invalidateSelection({ keepListUndo = false } = {}) {
    if (!keepListUndo) el("undoList").disabled = true;
    awaitingRoster = null;
    ++selectionGeneration;
    cancelScrub();
    remoteDuration = 0;
}
scrubber.onpointerdown = () => { scrubState = "active"; };
scrubber.onpointerup = () => {
    // Returning the thumb to its starting point fires input but no change.
    // End the preview here. Only change should send a seek to the room.
    if (scrubState === "active") {
        scrubState = "idle";
        dragging = false;
    }
};
scrubber.onpointercancel = cancelScrub;
scrubber.oninput = () => {
    if (scrubState === "cancelled") {
        scrubber.value = currentTime();
        return;
    }
    scrubState = "active";
    dragging = true;
};
scrubber.onchange = () => {
    if (scrubState === "cancelled" || scrubber.hidden || scrubber.disabled) {
        scrubber.value = currentTime();
        return;
    }
    scrubState = "idle";
    dragging = false;
    requestPlayback({ position: Number(scrubber.value), seek: true, roomTime: remote });
};
el("mute").onclick = () => {
    player.sound.muted = !player.sound.muted;
    savePreferences({ muted: player.sound.muted });
    if (!player.sound.muted) player.sound.enable();
    el("mute").textContent = player.sound.muted ? "Unmute" : "Mute";
};
el("volume").oninput = event => {
    player.sound.volume = Number(event.target.value);
    player.sound.muted = false;
    savePreferences({ volume: player.sound.volume, muted: false });
    player.sound.enable();
    el("mute").textContent = "Mute";
};
const stage = el("stage");
let statsTimer, statsGeneration = 0;
function showStats(visible) {
    const box = el("statsInfo"), generation = ++statsGeneration;
    clearTimeout(statsTimer);
    box.hidden = !visible;
    el("playbackStats").setAttribute("aria-pressed", String(visible));
    const output = box.querySelector("pre");
    output.textContent = "";
    if (!visible) return;
    let last;
    async function update() {
        let lines;
        try {
            if (castVideo) lines = await panel.stats();
            else {
                const video = el("video");
                const { totalVideoFrames: frames, droppedVideoFrames: dropped } = video.getVideoPlaybackQuality();
                const now = performance.now();
                const rate = last && frames >= last.frames ?
                    ((frames - last.frames) * 1000 / (now - last.now)).toFixed(1) : "…";
                last = { frames, now };
                let buffer = 0;
                for (let i = 0; i < video.buffered.length; i++) {
                    if (video.buffered.start(i) <= video.currentTime && video.currentTime <= video.buffered.end(i))
                        buffer = video.buffered.end(i) - video.currentTime;
                }
                lines = video.videoWidth && !video.hidden ? [
                    "Video   " + video.videoWidth + " × " + video.videoHeight + "   " + rate + " fps",
                    "Frames " + frames + "   Dropped " + dropped,
                    "Buffer " + buffer.toFixed(1) + " s   Speed " + video.playbackRate.toFixed(2) + "×"
                ] : ["No local video data available."];
            }
        } catch { lines = ["Playback data unavailable."]; }
        if (generation !== statsGeneration) return;
        const video = castVideo || el("video");
        lines.push("Player   " + video.clientWidth + " × " + video.clientHeight);
        output.textContent = lines.join("\n");
        statsTimer = setTimeout(update, 1000);
    }
    update();
}
el("playbackStats").onclick = () => showStats(el("statsInfo").hidden);
el("statsClose").onclick = () => { showStats(false); el("playbackStats").focus(); };
// The cast has its own media element. Only layout controls move between
// the two players. Local actions must never issue a playlist command.
let castVideo, previousTheater, castEvents;
const layoutControls = [el("playbackStats"), el("sideView"), el("theater"), el("full")];
const castWatching = () => castVideo && el("castSurface").dataset.role === "viewer";
function castPlayback(video, role) {
    if (video && video === castVideo) {
        updateCastSound();
        return;
    }
    if (castVideo) {
        showStats(false);
        castEvents.abort();
        if (document.pictureInPictureElement === castVideo) document.exitPictureInPicture().catch(() => {});
        el("castControls").hidden = true;
        el("volume").after(...layoutControls);
        theater(previousTheater && !el("transport").hidden);
        if (document.fullscreenElement === stage) document.exitFullscreen().catch(() => {});
        showFullscreen(false);
        castVideo = null;
    }
    if (!video) return;
    castVideo = video;
    if (preferences.castStats) showStats(true);
    previousTheater = el("session").classList.contains("theater");
    castEvents = new AbortController();
    const options = { signal: castEvents.signal };
    el("castActions").append(...layoutControls);
    el("castControls").hidden = false;
    el("castAspect").setAttribute("aria-pressed", String(preferences.castKeepAspect === true));
    el("castPause").hidden = role !== "viewer";
    el("castPip").hidden = !document.pictureInPictureEnabled || !video.requestPictureInPicture;
    if (role === "viewer") {
        video.volume = Number.isFinite(preferences.castVolume) ? Math.max(0, Math.min(1, preferences.castVolume)) : 1;
        video.muted = preferences.castMuted === true;
    }
    function size() {
        el("castSize").textContent = video.videoHeight ? video.videoWidth + " × " + video.videoHeight : "";
    }
    function playback() {
        const action = video.paused ? "Resume live" : "Pause locally";
        el("castPause").setAttribute("aria-label", action);
        el("castPause").title = action + " (Space)";
        el("castPause").querySelector("path").setAttribute("d", video.paused ? "M6 4l13 8-13 8z" : "M8 5v14M16 5v14");
        if (!video.paused) {
            const warning = el("castSurface").querySelector("[role=alert]");
            if (warning?.textContent.startsWith("Press play")) warning.textContent = "";
        }
    }
    video.addEventListener("resize", size, options);
    video.addEventListener("play", playback, options);
    video.addEventListener("pause", playback, options);
    video.addEventListener("dblclick", () => el("full").click(), options);
    size();
    playback();
    updateCastSound();
}
function updateCastSound() {
    const sound = castWatching() && castVideo.srcObject?.getAudioTracks().length;
    el("castMute").hidden = el("castVolume").hidden = !sound;
    if (!sound) return;
    const muted = castVideo.muted || !castVideo.volume;
    const label = muted ? "Unmute stream" : "Mute stream";
    el("castMute").title = label + " (M)";
    el("castMute").setAttribute("aria-label", label);
    el("castSound").setAttribute("d", muted ? "M16 9l6 6M22 9l-6 6" : "M16 8q4 4 0 8M19 5q7 7 0 14");
    el("castVolume").value = muted ? 0 : castVideo.volume;
}
function castSound(volume, muted) {
    if (!castWatching()) return;
    castVideo.volume = volume;
    castVideo.muted = muted;
    savePreferences({ castVolume: volume, castMuted: muted });
    updateCastSound();
}
el("castMute").onclick = () => {
    if (castWatching()) castSound(castVideo.volume || 1, !castVideo.muted && castVideo.volume > 0);
};
el("castVolume").oninput = event => castSound(Number(event.target.value), false);
el("castPause").onclick = () => {
    if (!castWatching()) return;
    if (castVideo.paused) castVideo.play().catch(() => note("Could not resume the stream. Leave and rejoin the cast."));
    else castVideo.pause();
};
el("castAspect").onclick = () => {
    const keep = el("castAspect").getAttribute("aria-pressed") !== "true";
    el("castAspect").setAttribute("aria-pressed", String(keep));
};
el("castPip").onclick = async () => {
    if (!castVideo) return;
    try {
        if (document.pictureInPictureElement === castVideo) await document.exitPictureInPicture();
        else await castVideo.requestPictureInPicture();
    } catch { note("Picture in picture is unavailable. Try fullscreen."); }
};
document.addEventListener("keydown", event => {
    if (event.altKey || event.ctrlKey || event.metaKey || event.repeat ||
        document.querySelector("dialog[open]") || event.target.closest("input,textarea,select,a,[contenteditable]")) return;
    if (event.target.closest("button") && (event.key === " " || !event.target.closest("#stage"))) return;
    if (event.key.toLowerCase() === "i" && el("playbackStats").getClientRects().length) {
        event.preventDefault();
        el("playbackStats").click();
        return;
    }
    if (!castVideo) return;
    const shortcut = { f:"full", t:"theater", m:"castMute", " ":"castPause" }[event.key.toLowerCase()];
    if (!shortcut || el(shortcut).hidden) return;
    event.preventDefault();
    el(shortcut).click();
});
function showTransport(visible) {
    el("transport").hidden = !visible;
    if (!visible && !castVideo) { theater(false); showStats(false); }
    const ready = el("ready");
    if (visible && ready.parentElement === el("roomActions")) el("toggle").after(ready);
    if (!visible && ready.parentElement !== el("roomActions")) el("invite").before(ready);
}

function theater(enabled) {
    el("session").classList.toggle("theater", enabled);
    el("theater").setAttribute("aria-pressed", String(enabled));
    const pinned = enabled && preferences.theaterSidebar === true;
    el("session").classList.toggle("pinned", pinned);
    el("sideView").setAttribute("aria-pressed", String(pinned));
    const label = pinned ? "Move sidebar below the video" : "Keep sidebar beside the video";
    el("sideView").setAttribute("aria-label", label);
    el("sideView").title = label;
}
el("sideView").onclick = () => {
    savePreferences({ theaterSidebar: !el("session").classList.contains("pinned") });
    theater(true);
    stage.scrollIntoView({ block: "start" });
};
el("theater").onclick = () => {
    theater(!el("session").classList.contains("theater"));
    if (el("session").classList.contains("theater")) stage.scrollIntoView({ block: "start" });
    else el("session").scrollIntoView({ block: "start" });
};

let hideTimer, touchedVideo;
function showFullscreen(active) {
    stage.classList.toggle("fullscreen", active);
    el("full").setAttribute("aria-pressed", String(active));
    revealControls();
}
function revealControls() {
    clearTimeout(hideTimer);
    stage.classList.remove("idle");
    if (!stage.classList.contains("fullscreen")) return;
    hideTimer = setTimeout(() => {
        if (stage.matches(":has(.controls :active, .controls :focus-visible)") ||
            !el("localRecovery").hidden || !el("resume").hidden || scrubState === "active") {
            revealControls();
        } else {
            stage.classList.add("idle");
        }
    }, 2500);
}
document.addEventListener("fullscreenchange", () => showFullscreen(document.fullscreenElement === stage));
document.addEventListener("keydown", event => {
    if (event.key === "Escape" && !document.fullscreenElement && stage.classList.contains("fullscreen")) {
        showFullscreen(false);
    }
});
stage.addEventListener("focusin", revealControls);
stage.addEventListener("keydown", revealControls);
stage.addEventListener("pointermove", event => {
    if (!stage.classList.contains("fullscreen") || event.pointerType === "touch") return;
    if (!stage.classList.contains("idle") || event.clientY >= stage.clientHeight - Math.max(80, stage.clientHeight * .12)) {
        revealControls();
    }
});
stage.addEventListener("pointerdown", event => {
    touchedVideo = event.target === (castVideo || el("video")) && event.pointerType === "touch";
    if (stage.classList.contains("fullscreen") && event.target !== (castVideo || el("video"))) revealControls();
});
// A tap on the picture operates the fullscreen controls, never the room clock.
// The video element is replaced on every load, so intercept before its handler.
stage.addEventListener("click", event => {
    if (!stage.classList.contains("fullscreen") || event.target !== (castVideo || el("video")) ||
        !(touchedVideo || event.pointerType === "touch" || event.sourceCapabilities?.firesTouchEvents)) return;
    event.stopPropagation();
    if (stage.classList.contains("idle")) revealControls();
    else if (el("localRecovery").hidden && el("resume").hidden) stage.classList.add("idle");
}, true);

el("full").onclick = async () => {
    if (document.fullscreenElement === stage) return document.exitFullscreen();
    if (stage.classList.contains("fullscreen")) return showFullscreen(false);
    try { await stage.requestFullscreen(); }
    catch { showFullscreen(true); }
};
// A held key can emit many changes. When the slider disappears during
// a roster refresh, the same key can even become a page-level shortcut.
document.addEventListener("keyup", event => heldControls.delete(event.key));
document.addEventListener("keydown", event => {
    const slider = event.target === scrubber;
    if (panel || !connected() || (!remote && !player.media) || document.querySelector("dialog[open]") ||
        event.altKey || event.ctrlKey || event.metaKey || (!slider && event.target.closest("input,button,select,a"))) return;
    if (![" ", "ArrowLeft", "ArrowRight"].includes(event.key) &&
        !(slider && ["ArrowUp", "ArrowDown", "Home", "End", "PageUp", "PageDown"].includes(event.key))) return;
    if (!event.repeat) heldControls.set(event.key, { generation: selectionGeneration, slider });
    const held = heldControls.get(event.key);
    if (held?.generation !== selectionGeneration || held.slider !== slider) return event.preventDefault();
    if (slider) {
        scrubState = "active";
        return;
    }
    if (event.key === " ") {
        if (!event.repeat) toggle();
    } else skip(event.key === "ArrowLeft" ? -seekStep() : seekStep());
    event.preventDefault();
});

async function loadServerChoice() {
    if (location.protocol === "https:") {
        // A hosted invite can only refer to the server behind this origin.
        el("roomServer").replaceChildren(new Option(location.hostname, "hosted", true, true));
        return;
    }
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

export async function startLobby(wasEdited) {
    try {
        player = await createPlayer(el("video"), mediaEvents());
        defaults = call("defaults");
    } catch {
        return "The browser playback module could not load. Check WebAssembly support and reload.";
    }
    try {
        await loadServerChoice();
    } catch {
        return "Could not load the Sorotte server. Reload the page and try again.";
    }
    showRecentRooms();
    if (Number.isFinite(preferences.volume)) player.sound.volume = Math.max(0, Math.min(1, preferences.volume));
    player.sound.muted = preferences.muted === true;
    el("volume").value = player.sound.volume;
    el("remoteHint").hidden = !el("remoteOnly").checked;
    el("settingsButton").disabled = el("manageSources").disabled = el("connect").disabled = false;
    const saved = read("sessionStorage", "sorotte.session");
    if (!wasEdited() && preferences.restore !== false && saved?.room === el("room").value &&
        saved.server === el("roomServer").value && performance.getEntriesByType("navigation")[0]?.type === "reload") {
        el("name").value = saved.name;
        el("remoteOnly").checked = saved.remote === true;
        el("remoteHint").hidden = !el("remoteOnly").checked;
        el("join").requestSubmit();
    }
}
