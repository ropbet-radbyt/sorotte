// Plex credentials stay in this tab. Only account-discovered HTTPS origins
// receive a server token. A room entry can identify an item, never a request URL.
import { findCopy, playableParts } from "./plex-match.js";

const el = id => document.getElementById(id);
const account = "https://plex.tv/api/v2";
const setStatus = text => { el("plexStatus").textContent = text; };
const validKey = value => /^\d{1,20}$/.test(String(value));

function reference(value) {
    const match = /^plex:\/\/([a-zA-Z0-9_-]+)\/metadata\/(\d{1,20})(?:\?|$)/i.exec(value || "");
    return match && { machine: match[1], key: match[2] };
}

function servers(resources) {
    const result = [];
    for (const server of resources) {
        if (!server.provides?.split(",").includes("server") || !server.accessToken) continue;
        const origins = [];
        for (const connection of server.connections || []) {
            if (!URL.canParse(connection.uri)) continue;
            const url = new URL(connection.uri);
            if (url.protocol !== "https:" || !url.hostname.endsWith(".plex.direct") ||
                url.username || url.password || connection.relay) continue;
            origins.push({ origin: url.origin, local: connection.local });
        }
        origins.sort((a, b) => Number(b.local) - Number(a.local));
        if (origins.length) result.push({
            name: server.name, machine: server.clientIdentifier, token: server.accessToken, origins,
        });
    }
    return result;
}

export function createLibrary(play, stop) {
    let discovered = [], requested, client, active, poll;
    let choose, target, latest;
    const dialog = el("library");
    const clear = () => el("results").replaceChildren();

    function begin() {
        active?.abort();
        clearTimeout(poll);
        active = new AbortController();
        return active.signal;
    }

    async function request(url, signal, token, method = "GET") {
        const headers = { Accept: "application/json", "X-Plex-Product": "Sorotte Web",
            "X-Plex-Client-Identifier": client, "X-Plex-Version": "0.2" };
        if (token) headers["X-Plex-Token"] = token;
        const response = await fetch(url, {
            method, headers, credentials: "omit", redirect: "error", cache: "no-store",
            signal: AbortSignal.any([signal, AbortSignal.timeout(6500)]),
        });
        if (!response.ok) throw Error("Plex request failed");
        const data = await response.json();
        signal.throwIfAborted();
        return data;
    }

    function disconnect() {
        begin();
        discovered = [];
        client = null;
        el("servers").replaceChildren();
        el("authorize").removeAttribute("href");
        el("query").value = "";
        el("search").hidden = el("unlink").hidden = el("authorize").hidden = true;
        el("linkPlex").hidden = false;
        clear();
        setStatus("Use your own Plex account to play a browser-compatible file. Access lasts until you disconnect or leave.");
    }

    function fail(signal) {
        if (signal.aborted) return;
        if (!discovered.length) disconnect();
        setStatus("Could not reach Plex. Check access to the server and allow local network access if prompted.");
    }

    async function signIn() {
        const signal = begin();
        // Reuse only the device identifier, never the account token, across
        // sign-ins. Clearing browser storage creates a new Plex device.
        client = crypto.randomUUID();
        try {
            const previous = localStorage.getItem("sorotte.plex.client");
            if (previous) client = previous;
            else localStorage.setItem("sorotte.plex.client", client);
        } catch { /* Private browsing still works with a temporary ID. */ }
        el("linkPlex").hidden = true;
        setStatus("Requesting a sign-in link…");
        try {
            const pin = await request(account + "/pins?strong=true", signal, null, "POST");
            if (!validKey(pin.id) || !pin.code) throw Error("Missing PIN");
            const params = new URLSearchParams({ clientID: client, code: pin.code, "context[device][product]": "Sorotte Web" });
            el("authorize").href = "https://app.plex.tv/auth#?" + params;
            el("authorize").hidden = false;
            setStatus("Approve Sorotte on Plex, then return to this tab.");
            const expires = Date.now() + 180000;
            async function check() {
                try {
                    if (Date.now() > expires) {
                        disconnect();
                        setStatus("The sign-in link expired. Sign in again.");
                        return;
                    }
                    const { authToken } = await request(account + "/pins/" + pin.id, signal);
                    if (!authToken) { poll = setTimeout(check, 2200); return; }
                    el("authorize").hidden = true;
                    el("authorize").removeAttribute("href");
                    setStatus("Finding servers…");
                    const resources = await request(account + "/resources?includeHttps=1&includeRelay=0", signal, authToken);
                    discovered = servers(resources);
                    if (!discovered.length) {
                        disconnect();
                        setStatus("No accessible Plex server with a secure plex.direct connection was found.");
                        return;
                    }
                    el("servers").replaceChildren(...discovered.map((s, i) => new Option(s.name, String(i))));
                    if (discovered.length > 1) {
                        el("servers").prepend(new Option("Choose a server", ""));
                        el("servers").value = "";
                    }
                    el("unlink").hidden = el("search").hidden = false;
                    offer();
                } catch { fail(signal); }
            }
            poll = setTimeout(check, 2000);
        } catch { fail(signal); }
    }

    function result(label, callback) {
        const button = document.createElement("button");
        button.type = "button";
        button.textContent = label;
        button.onclick = callback;
        el("results").append(button);
    }

    function offer() {
        clear();
        if (target && !requested) {
            if (!el("servers").value) {
                setStatus("Choose a server to find " + target.name + ".");
                return;
            }
            matchRoomVideo();
            return;
        }
        const index = requested ? discovered.findIndex(s => s.machine === requested.machine) : -1;
        if (index < 0) {
            setStatus(requested ? "The room’s server is unavailable. Search your own library for a matching copy." :
                "Search for a movie, show or episode. Only Direct Play is available.");
            return;
        }
        el("servers").value = String(index);
        setStatus("The room selected an item on " + discovered[index].name + ".");
        result("Open room selection", () => browse("item", requested.key));
    }

    function openPart(server, origin, part, name, key) {
        const url = new URL(part.path, origin);
        if (url.origin !== origin || !url.pathname.startsWith("/library/parts/")) throw Error("Invalid part");
        url.searchParams.set("X-Plex-Token", server.token);
        dialog.close();
        choose({ name: part.name || name || "Video", size: part.size, duration: part.duration,
            url: url.href, plex: { machine: server.machine, key: String(key) } });
    }

    async function matchRoomVideo() {
        const server = discovered[Number(el("servers").value)];
        const signal = begin();
        // The roster may supply byte count and duration while the viewer
        // is authorizing Plex in a separate tab.
        const video = latest();
        if (video?.key !== target.key || video.legacy !== target.legacy) {
            setStatus("The room selection changed. Reopen Plex to find the current video.");
            return;
        }
        clear();
        setStatus("Finding " + video.name + " on " + server.name + "…");
        for (const { origin } of server.origins) {
            try {
                const { match, candidates, complete } = await findCopy(video, async route =>
                    (await request(origin + route, signal, server.token)).MediaContainer);
                if (signal.aborted || !dialog.open) return;
                if (match) {
                    openPart(server, origin, match, video.name, match.key);
                    return;
                }
                for (const part of candidates.slice(0, 20)) {
                    const label = [part.title, part.name, part.size && Math.round(part.size / 1048576) + " MB"]
                        .filter(Boolean).join(" · ");
                    result(label || "Video", () => openPart(server, origin, part, video.name, part.key));
                }
                if (candidates.length) setStatus("Check which version matches " + video.name + " before opening it.");
                else if (!complete) setStatus("Plex returned incomplete results. Search by title to choose your copy.");
                else setStatus("No match for " + video.name + " on " + server.name + ". Search by title or try another server.");
                return;
            } catch { if (signal.aborted) return; }
        }
        setStatus("Could not look up " + video.name + " on " + server.name + ". Try searching by title or check server access.");
    }

    async function browse(kind, key) {
        if (!el("servers").value) return setStatus("Choose a server to search.");
        const server = discovered[Number(el("servers").value)];
        if (!server || (kind !== "search" && !validKey(key))) return;
        const signal = begin();
        clear();
        setStatus("Loading…");
        const route = kind === "search" ? "/hubs/search?" + new URLSearchParams({ query: key, limit: "30" }) :
            "/library/metadata/" + key + (kind === "children" ? "/children" : "");
        for (const { origin } of server.origins) {
            try {
                const data = await request(origin + route, signal, server.token);
                const container = data.MediaContainer;
                if (kind === "item") {
                    const item = container.Metadata?.[0];
                    const [part] = playableParts(item);
                    if (!part) { setStatus("No single-file video was available."); return; }
                    openPart(server, origin, part, item.title, key);
                    return;
                }
                const rows = container.Metadata || (container.Hub || []).flatMap(hub => hub.Metadata || []);
                const videos = rows.filter(item => validKey(item.ratingKey) &&
                    ["episode", "movie", "show", "season"].includes(item.type));
                for (const item of videos.slice(0, 100)) {
                    const label = [item.grandparentTitle, item.parentTitle, item.title, item.year].filter(Boolean).join(" · ");
                    result(label, () => browse(["show", "season"].includes(item.type) ? "children" : "item", item.ratingKey));
                }
                setStatus(videos.length ? "Choose a title. Playback uses the original file." : "No matching titles.");
                return;
            } catch { if (signal.aborted) return; }
        }
        fail(signal);
    }

    el("linkPlex").onclick = signIn;
    el("unlink").onclick = () => {
        disconnect();
        stop();
    };
    el("closePlex").onclick = () => dialog.close();
    dialog.onclose = () => { if (!discovered.length) disconnect(); else begin(); };
    el("servers").onchange = () => {
        begin();
        clear();
        if (target && !requested) offer();
        else setStatus("Search this server.");
    };
    el("search").onsubmit = event => {
        event.preventDefault();
        browse("search", el("query").value.trim());
    };

    return {
        open(item, onChoose = play, current = () => item) {
            choose = onChoose;
            latest = current;
            target = item;
            requested = reference(item?.plex);
            dialog.showModal();
            if (discovered.length) offer();
            else disconnect();
            if (!discovered.length && target && !requested) {
                setStatus("Sign in to find " + target.name + " on Plex. Only your selected server receives the file name and size.");
            }
        },
        disconnect,
    };
}
