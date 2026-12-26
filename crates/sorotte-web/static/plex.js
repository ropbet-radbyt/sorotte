// Only account-discovered HTTPS origins
// receive a server token. A room entry can identify an item, never a request URL.
import { readPlex, savePlex, updatePlex } from "./storage.js";
import { findCopy, playableParts } from "./plex-match.js";

const el = id => document.getElementById(id);
const account = "https://plex.tv/api/v2";
const setStatus = text => { el("plexStatus").textContent = text; };
const validKey = value => /^\d{1,20}$/.test(String(value));

function servers(resources) {
    const result = [];
    for (const server of resources) {
        if (!server.provides?.split(",").includes("server") || !server.accessToken || !server.clientIdentifier) continue;
        const origins = [];
        for (const connection of server.connections || []) {
            if (!URL.canParse(connection.uri)) continue;
            const url = new URL(connection.uri);
            if (url.protocol !== "https:" || !url.hostname.endsWith(".plex.direct") ||
                url.username || url.password || connection.relay) continue;
            if (!origins.some(item => item.origin === url.origin)) {
                origins.push({ origin: url.origin, local: Boolean(connection.local) });
            }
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
    let choose, target, browsing = false;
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
        if (!response.ok) throw Object.assign(Error("Plex request failed"), { status: response.status });
        const data = await response.json();
        signal.throwIfAborted();
        return data;
    }

    // Plex advertises LAN addresses even to viewers outside that network.
    // Give the preferred route a head start, then try a different network.
    // Race only read-only library requests, never streams or account writes.
    async function libraryRequest(server, route, signal) {
        const origins = [...server.origins];
        const first = origins.shift();
        const other = origins.findIndex(item => item.local !== first.local);
        if (other > 0) origins.unshift(...origins.splice(other, 1));
        const stop = new AbortController();
        const active = AbortSignal.any([signal, stop.signal]);
        const read = async item => {
            active.throwIfAborted();
            const data = await request(item.origin + route, active, server.token);
            if (!data?.MediaContainer) throw Error("Missing Plex library response");
            return { item, container: data.MediaContainer };
        };
        let timer;
        try {
            const preferred = read(first);
            const attempts = [preferred];
            if (origins.length) {
                const delay = new Promise(resolve => {
                    timer = setTimeout(resolve, 300);
                    preferred.catch(resolve);
                });
                attempts.push(delay.then(async () => {
                    for (const item of origins) {
                        try { return await read(item); }
                        catch { active.throwIfAborted(); }
                    }
                    throw Error("No Plex connection available");
                }));
            }
            const { item, container } = await Promise.any(attempts);
            signal.throwIfAborted();
            // Keep this preference only for this discovery and account.
            server.origins = [item, ...server.origins.filter(entry => entry !== item)];
            return { origin: item.origin, container };
        } finally {
            clearTimeout(timer);
            stop.abort();
        }
    }

    // A saved login belongs to this origin, independently of a room or
    // playback session. Server credentials are rediscovered on every visit.
    let login, storageNotice = "";
    let phase = "restoring";
    const events = typeof BroadcastChannel === "function" ? new BroadcastChannel("sorotte-plex") : null;

    function controls() {
        const idle = phase === "idle";
        el("linkPlex").hidden = el("plexPreference").hidden = !idle;
        el("retryPlex").hidden = phase !== "offline";
        el("unlink").hidden = !login;
        el("search").hidden = !discovered.length;
        if (phase !== "pin") {
            el("authorize").hidden = true;
            el("authorize").removeAttribute("href");
        }
        el("plexStorage").textContent = storageNotice || (idle ?
            "On a shared computer, turn this off before signing in." :
            login?.id ? "Signed in on this browser. Disconnect clears the saved login and stops Plex in other Sorotte tabs." :
                login ? "Signed in for this tab only." : "");
    }

    function reset(message) {
        begin();
        login = null;
        client = null;
        discovered = [];
        el("servers").replaceChildren();
        el("query").value = "";
        clear();
        phase = "idle";
        controls();
        setStatus(message || "Sign in to search your Plex servers and play a browser-compatible file.");
    }

    async function disconnect(message) {
        const id = login?.id;
        storageNotice = "";
        reset(message);
        stop();
        if (!id) return;
        el("linkPlex").disabled = true;
        try {
            await updatePlex(id);
            events?.postMessage({ forget: id });
        } catch {
            storageNotice = "Couldn’t clear saved access. Clear site data for Sorotte before leaving this browser.";
            controls();
        } finally { el("linkPlex").disabled = false; }
    }

    function fail(signal) {
        if (signal.aborted) return;
        if (!discovered.length) reset();
        setStatus("Could not reach Plex. Check access to the server and allow local network access if prompted.");
    }

    async function saveSelection() {
        const account = login;
        const machine = selected()?.machine || null;
        if (!account || machine === account.machine) return;
        account.machine = machine;
        if (!account.id) return;
        try { await updatePlex(account.id, machine); }
        catch {
            if (account !== login) return;
            storageNotice = "Signed in, but this browser couldn’t save the server choice.";
            controls();
        }
    }

    async function discover() {
        const signal = begin();
        phase = "discovering";
        controls();
        setStatus("Finding Plex servers…");
        changed();
        try {
            const resources = await request(account + "/resources?includeHttps=1&includeRelay=0", signal, login.token);
            discovered = servers(resources);
            if (!discovered.length) {
                phase = "offline";
                setStatus("No accessible Plex server with a secure plex.direct connection was found.");
            } else {
                const list = el("servers");
                list.replaceChildren(...discovered.map((s, i) => new Option(s.name, String(i))));
                const previous = discovered.findIndex(server => server.machine === login.machine);
                // Never quietly send filenames to another server if the saved one disappeared.
                if (discovered.length > 1 || (login.machine && previous === -1)) {
                    list.prepend(new Option("Choose a server", ""));
                    list.value = previous < 0 ? "" : String(previous);
                }
                phase = "connected";
                if (selected()) saveSelection();
                offer();
            }
        } catch (error) {
            if (signal.aborted) return;
            if (error.status === 401 || error.status === 403) {
                await disconnect("Plex rejected the saved sign-in. Sign in again to reconnect.");
                return;
            }
            phase = "offline";
            setStatus("Couldn’t reach Plex. Your sign-in is still available. Retry when you’re online.");
        }
        controls();
        changed();
    }

    async function restore() {
        const signal = begin();
        setStatus("Checking for a saved Plex sign-in…");
        try {
            const saved = await readPlex();
            if (signal.aborted) return;
            if (saved) {
                client = saved.client;
                login = saved;
                return discover();
            }
        } catch {
            if (signal.aborted) return;
            storageNotice = "Couldn’t read saved Plex access. Sign in again or clear Sorotte’s site data.";
        }
        reset();
        changed();
    }

    if (events) events.onmessage = ({ data }) => {
        if (!data?.forget) return;
        if (phase === "restoring") restore();
        else if (login?.id === data.forget) {
            storageNotice = "";
            reset("Plex was disconnected in another tab.");
            stop();
        }
    };

    async function signIn() {
        const signal = begin();
        const persist = el("rememberPlex").checked;
        client = crypto.randomUUID();
        try {
            const previous = localStorage.getItem("sorotte.plex.client");
            if (previous) client = previous;
            else localStorage.setItem("sorotte.plex.client", client);
        } catch { /* Private browsing still works with a temporary ID. */ }
        phase = "pin";
        storageNotice = "";
        controls();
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
                    if (signal.aborted) return;
                    if (Date.now() > expires) return reset("The sign-in link expired. Sign in again.");
                    const { authToken } = await request(account + "/pins/" + pin.id, signal);
                    if (!authToken) { poll = setTimeout(check, 2200); return; }
                    phase = "saving";
                    controls();
                    let id;
                    if (persist) {
                        try { id = await savePlex(client, authToken, signal); }
                        catch { storageNotice = "Couldn’t save the sign-in. Plex is available in this tab only."; }
                    }
                    if (signal.aborted) return;
                    login = { id, token: authToken, client };
                    await discover();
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
        browsing = false;
        clear();
        if (!selected()) setStatus(login.machine ? "Your previous server is unavailable. Choose a server." : "Choose a server to use for matching.");
        else if (!choose) setStatus("Connected. Sorotte will look here when a local copy is unavailable.");
        else if (target) setStatus("Finding " + target.name + "…");
        else setStatus("Search for a movie, show or episode.");
    }

    function media(server, origin, part, name, key) {
        const url = new URL(part.path, origin);
        if (url.origin !== origin || !url.pathname.startsWith("/library/parts/")) throw Error("Invalid part");
        url.searchParams.set("X-Plex-Token", server.token);
        return { name: part.name || name || "Video", title: part.title, size: part.size, duration: part.duration,
            url: url.href, client, mediaIndex: part.mediaIndex, plex: { machine: server.machine, key: String(key) } };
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
        try {
            let origin;
            const { match, candidates, complete } = await findCopy(video, async route => {
                const result = await libraryRequest(server, route, signal);
                origin = result.origin;
                return result.container;
            }, server.machine);
            signal.throwIfAborted();
            const copy = part => media(server, origin, part, video.name, part.key);
            if (match) return { copy: copy(match) };
            return {
                candidates: candidates.slice(0, 20).map(part => ({ copy: copy(part), title: part.title })),
                message: candidates.length ? "Choose the matching version on Plex." :
                    !complete ? "Plex returned incomplete results. Try searching by title." :
                        "No matching file on " + server.name + ". Try searching by title.",
            };
        } catch {
            if (signal.aborted) return {};
        }
        return { message: "Couldn’t search " + server.name + ". Check server access or try again." };
    }

    function present(video, outcome) {
        if (!dialog.open || !target || browsing) return;
        if (outcome.copy) return dialog.close();
        clear();
        if (video.key !== target.key) {
            setStatus("The room selection changed. Reopen Plex to find the current video.");
        } else {
            versions(outcome.candidates || []);
            setStatus(outcome.message);
        }
    }

    // Browse the complete response without building an entire long season's
    // worth of buttons or asking the server for the same list again.
    function showTitles(videos, start = 0) {
        const pageSize = 100;
        const end = Math.min(start + pageSize, videos.length);
        const turnPage = offset => {
            showTitles(videos, offset);
            el("results").firstElementChild.focus();
        };
        clear();
        if (start) result("Previous page", () => turnPage(start - pageSize));
        for (const item of videos.slice(start, end)) {
            const label = [item.grandparentTitle, item.parentTitle, item.title, item.year].filter(Boolean).join(" · ");
            result(label, () => browse(["show", "season"].includes(item.type) ? "children" : "item", item.ratingKey));
        }
        if (end < videos.length) result("Next page", () => turnPage(end));
        const page = videos.length > pageSize ? `Page ${1 + start / pageSize} of ${Math.ceil(videos.length / pageSize)}. ` : "";
        setStatus(videos.length ? page + "Choose a title. Playback uses the original file." : "No matching titles.");
    }

    async function browse(kind, key) {
        if (!el("servers").value) return setStatus("Choose a server to search.");
        const server = discovered[Number(el("servers").value)];
        if (!server || (kind !== "search" && !validKey(key))) return;
        // The room can finish its lookup independently. Once the viewer
        // starts browsing, only their search should update this dialog.
        browsing = true;
        const signal = begin();
        clear();
        setStatus("Loading…");
        const route = kind === "search" ? "/hubs/search?" + new URLSearchParams({ query: key, limit: "30" }) :
            "/library/metadata/" + key + (kind === "children" ? "/children" : "");
        try {
            const { origin, container } = await libraryRequest(server, route, signal);
            signal.throwIfAborted();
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
            showTitles(videos);
        } catch {
            if (!signal.aborted) fail(signal);
        }
    }

    el("linkPlex").onclick = signIn;
    el("unlink").onclick = () => disconnect("Disconnected from Plex on this browser.");
    el("retryPlex").onclick = discover;
    el("closePlex").onclick = () => dialog.close();
    dialog.onclose = () => {
        if (phase === "pin") reset();
        else if (phase === "connected") begin();
        choose = target = null;
        clear();
    };
    el("servers").onchange = () => {
        begin();
        saveSelection();
        offer();
        changed();
    };
    el("search").onsubmit = event => {
        event.preventDefault();
        browse("search", el("query").value.trim());
    };

    restore();
    return {
        open(item, onChoose) {
            choose = onChoose;
            target = item;
            el("plexQuery").hidden = !choose;
            dialog.showModal();
            if (discovered.length) {
                offer();
                if (target) changed();
            }
            if (phase === "idle" && target) {
                setStatus("Sign in to find " + target.name + " on Plex. Only your selected server receives the file name and size.");
            }
        },
        get machine() { return selected()?.machine; },
        get server() { return selected()?.name; },
        get connected() { return Boolean(login); },
        get status() {
            if (phase === "restoring" || phase === "discovering") return "Checking your Plex connection…";
            if (phase === "offline") return "Plex is unavailable. Retry the connection in Manage Plex.";
            if (selected()) return "Sorotte searches " + selected().name + " when there’s no local match.";
            if (login) return "Choose a server to enable matching.";
            return "If there’s no local match, Sorotte can search Plex by filename and size.";
        },
        find, present,
    };
}
