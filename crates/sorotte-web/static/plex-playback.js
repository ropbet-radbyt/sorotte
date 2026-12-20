// Keep the physical stream and account-specific progress out of the room.
import { call } from "./core.js";
const base = "/video/:/transcode/universal/";
let hls;

function identity(media) {
    return {
        "X-Plex-Product": "Sorotte Web", "X-Plex-Version": "0.2",
        "X-Plex-Client-Identifier": media.client, "X-Plex-Platform": "Chrome",
    };
}

export function streamOptions(media, session) {
    const [videoResolution, maxVideoBitrate] = media.quality === "720" ?
        ["1280x720", "4000"] : ["1920x1080", "10000"];
    return new URLSearchParams({
        ...identity(media), session, path: "/library/metadata/" + media.plex.key,
        mediaIndex: String(media.mediaIndex), partIndex: "0", protocol: "hls",
        directPlay: "0", directStream: "0", videoResolution, maxVideoBitrate,
        videoQuality: "100", audioBoost: "100", subtitleSize: "100", subtitles: "burn",
        "X-Plex-Client-Profile-Name": "Chrome", "X-Plex-Session-Identifier": session,
    });
}

export function transcode(video, media, fail) {
    const session = crypto.randomUUID();
    // Two tabs can use the same saved login. Each conversion needs its
    // own playback identity for the decision, playlist, segments and stop.
    media = { ...media, client: session };
    const source = new URL(media.url);
    const token = source.searchParams.get("X-Plex-Token");
    const args = streamOptions(media, session);
    const root = source.origin + base;
    let engine, closed = false;
    hls ??= new Promise((resolve, reject) => {
        const script = document.createElement("script");
        script.src = "/hls.js";
        script.onload = resolve;
        script.onerror = reject;
        document.head.append(script);
    });
    // Request a playback decision for this exact version and session.
    // Starting HLS without it can reuse a previous Direct Play decision.
    const decision = new URL(root + "decision?" + args);
    decision.searchParams.set("X-Plex-Token", token);
    const prepare = fetch(decision, { redirect: "error", credentials: "omit", cache: "no-store",
        headers: { Accept: "application/json" }, signal: AbortSignal.timeout(15000) }).then(async response => {
        if (!response.ok) throw Error("Plex refused conversion");
        const result = (await response.json()).MediaContainer;
        if (Number(result?.generalDecisionCode) >= 2000) throw Error("Plex rejected this version");
    });
    Promise.all([hls, prepare]).then(() => {
        if (closed) return;
        if (!window.Hls?.isSupported()) throw Error("HLS unavailable");
        engine = new window.Hls({
            enableWorker: false, lowLatencyMode: false,
            xhrSetup(xhr, address) {
                const url = new URL(address);
                if (url.origin !== source.origin || !url.pathname.startsWith(base)) {
                    throw Error("Unexpected segment destination");
                }
                for (const [key, value] of Object.entries(identity(media))) url.searchParams.set(key, value);
                url.searchParams.set("X-Plex-Session-Identifier", session);
                url.searchParams.set("X-Plex-Token", token);
                xhr.open("GET", url.href, true);
            },
        });
        engine.on(window.Hls.Events.ERROR, (_, error) => { if (!closed && error.fatal) fail(); });
        engine.loadSource(root + "start.m3u8?" + args);
        engine.attachMedia(video);
    }).catch(() => { if (!closed) fail(); });
    function stop() {
        if (closed) return;
        closed = true;
        window.removeEventListener("pagehide", stop);
        engine?.destroy();
        fetch(root + "stop?" + new URLSearchParams({ session, ...identity(media), "X-Plex-Token": token }), {
            credentials: "omit", redirect: "error", keepalive: true,
        }).catch(() => {});
    }
    window.addEventListener("pagehide", stop);
    return stop;
}

// Serialize requests for the same item across reopens. Only successful
// responses commit a receipt. A later play cancels any scheduled old stop.
const deliveries = new Map();
export function forgetProgress() {
    for (const delivery of deliveries.values()) {
        clearTimeout(delivery.timer);
        delivery.abort.abort();
    }
    deliveries.clear();
}

export function progress(media, warn) {
    const source = new URL(media.url);
    const token = source.searchParams.get("X-Plex-Token");
    const key = media.plex.key;
    const id = JSON.stringify([media.plex.machine || source.origin, key]);
    let previous, last, warned = false, delivery;

    function enqueue(state) {
        if (!delivery) {
            delivery = deliveries.get(id) || { pending: Promise.resolve(), abort: new AbortController() };
            deliveries.set(id, delivery);
        }
        const owner = delivery;
        if (owner.abort.signal.aborted) return;
        // sample() already refreshed last. A slow in-flight request owns
        // this state until it settles, including the retry timer on failure.
        // Never skip a transition queued behind an earlier state or stop.
        if (state !== "stopped" && (owner.retry === state ||
            (!owner.queued && owner.active === state))) return;
        clearTimeout(owner.timer);
        owner.retry = null;
        const sample = { state, ...last };
        if (owner.queued?.state === state && state !== "stopped") {
            Object.assign(owner.queued, sample);
            return;
        }
        owner.queued = sample;
        owner.pending = owner.pending.then(async () => {
            if (owner.abort.signal.aborted) return;
            const result = call("timeline", { key, ...sample, previous, now: performance.now() / 1000 });
            if (owner.queued === sample) owner.queued = null;
            if (!result) return;
            owner.active = state;
            const args = new URLSearchParams(result.query);
            for (const [key, value] of Object.entries(identity(media))) args.append(key, value);
            try {
                const response = await fetch(source.origin + "/:/timeline?" + args, {
                    headers: { "X-Plex-Token": token },
                    signal: AbortSignal.any([owner.abort.signal, AbortSignal.timeout(6000)]),
                    credentials: "omit", redirect: "error", cache: "no-store", keepalive: true,
                });
                if (!response.ok) throw Error();
                previous = result.previous;
                warned = false;
                if (state === "stopped" && !owner.queued && deliveries.get(id) === owner) {
                    deliveries.delete(id);
                    last = null;
                }
            } catch {
                if (owner.abort.signal.aborted) return;
                if (!warned) warn("Plex could not save your watch progress. Retrying…");
                warned = true;
                if (!owner.queued) {
                    owner.retry = state;
                    owner.timer = setTimeout(() => {
                        owner.retry = null;
                        enqueue(state);
                    }, result.retryMs);
                }
            } finally {
                owner.active = null;
            }
        });
    }

    return {
        sample(video) {
            if (video.seeking || video.readyState < 2 || !Number.isFinite(video.duration) ||
                (!last && (video.paused || video.currentTime <= 0))) return;
            last = { time: video.currentTime, duration: video.duration };
            enqueue(video.paused ? "paused" : "playing");
        },
        pause(video) {
            if (!last) return;
            if (!video.seeking && Number.isFinite(video.currentTime)) last.time = video.currentTime;
            enqueue("paused");
        },
        stop() {
            if (!last || delivery?.queued?.state === "stopped") return;
            enqueue("stopped");
        },
    };
}
