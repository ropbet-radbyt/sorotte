// Plex credentials stay in this tab. Only account-discovered HTTPS origins
// receive a server token. A room entry can identify an item, never a request URL.
import { findCopy, playableParts } from "./plex-match.js";

const el = id => document.getElementById(id);
const account = "https://plex.tv/api/v2";
const setStatus = text => { el("plexStatus").textContent = text; };
const validKey = value => /^\d{1,20}$/.test(String(value));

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

export function createLibrary(changed, stop) {
    let discovered = [], client, active, poll;
    let choose, target;
    const dialog = el("library");
    const clear = () => el("results").replaceChildren();
    const selected = () => el("servers").value ? discovered[Number(el("servers").value)] : null;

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
                    changed();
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
        if (!selected()) setStatus("Choose a server for this tab.");
        else if (!choose) setStatus("Connected. Sorotte will look here when a local copy is unavailable.");
        else if (target) setStatus("Finding " + target.name + "…");
        else setStatus("Search for a movie, show or episode. Only Direct Play is available.");
    }

    function media(server, origin, part, name, key) {
        const url = new URL(part.path, origin);
        if (url.origin !== origin || !url.pathname.startsWith("/library/parts/")) throw Error("Invalid part");
        url.searchParams.set("X-Plex-Token", server.token);
        return { name: part.name || name || "Video", size: part.size, duration: part.duration,
            url: url.href, plex: { machine: server.machine, key: String(key) } };
    }

    function openPart(copy) {
        dialog.close();
        choose(copy);
    }

    function versions(candidates) {
        for (const { copy, title } of candidates) {
            const label = [title, copy.name, copy.size && Math.round(copy.size / 1048576) + " MB"]
                .filter(Boolean).join(" · ");
            result(label, () => openPart(copy));
        }
    }

    // Room lookups have their own lifetime. Closing the search dialog or
    // browsing an unrelated title must not cancel a pending playlist change.
    async function find(video, signal) {
        const server = selected();
        if (!server) return {};
        for (const { origin } of server.origins) {
            try {
                const { match, candidates, complete } = await findCopy(video, async route =>
                    (await request(origin + route, signal, server.token)).MediaContainer, server.machine);
                const copy = part => media(server, origin, part, video.name, part.key);
                if (match) return { copy: copy(match) };
                return {
                    candidates: candidates.slice(0, 20).map(part => ({ copy: copy(part), title: part.title })),
                    message: candidates.length ? "Choose the matching version on Plex." :
                        !complete ? "Plex returned incomplete results. Try searching by title." :
                            "No matching file on " + server.name + ". Try searching by title.",
                };
            } catch { if (signal.aborted) return {}; }
        }
        return { message: "Couldn’t search " + server.name + ". Check server access or try again." };
    }

    function present(video, outcome) {
        if (!dialog.open || !target) return;
        if (outcome.copy) return dialog.close();
        clear();
        if (video.key !== target.key) {
            setStatus("The room selection changed. Reopen Plex to find the current video.");
        } else {
            versions(outcome.candidates || []);
            setStatus(outcome.message);
        }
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
                    const parts = playableParts(item);
                    if (!parts.length) { setStatus("No single-file video was available."); return; }
                    const copy = part => media(server, origin, part, item.title, key);
                    if (parts.length === 1) openPart(copy(parts[0]));
                    else {
                        setStatus("Choose a version.");
                        versions(parts.map(part => ({ copy: copy(part), title: part.title })));
                    }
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
        offer();
        changed();
    };
    el("search").onsubmit = event => {
        event.preventDefault();
        browse("search", el("query").value.trim());
    };

    return {
        open(item, onChoose) {
            choose = onChoose;
            target = item;
            el("plexQuery").hidden = !choose;
            dialog.showModal();
            if (discovered.length) {
                offer();
                if (target) changed();
            } else disconnect();
            if (!discovered.length && target) {
                setStatus("Sign in to find " + target.name + " on Plex. Only your selected server receives the file name and size.");
            }
        },
        get server() { return selected()?.name; },
        get connected() { return Boolean(discovered.length); },
        find, present, disconnect,
    };
}
