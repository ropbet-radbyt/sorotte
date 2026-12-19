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

// Each viewer reports only observed playback of their own Plex version.
// A paused preload alone must never reset an existing resume position.
export function progress(media, warn) {
    const source = new URL(media.url);
    const token = source.searchParams.get("X-Plex-Token");
    let previous, last, pending = Promise.resolve(), warned = false;
    function report(state) {
        const result = call("timeline", { key: media.plex.key, state, ...last, previous, now: performance.now() / 1000 });
        if (!result) return;
        previous = result.previous;
        const args = new URLSearchParams(result.query);
        for (const [key, value] of Object.entries(identity(media))) args.append(key, value);
        pending = pending.then(async () => {
            const response = await fetch(source.origin + "/:/timeline?" + args, {
                headers: { "X-Plex-Token": token }, signal: AbortSignal.timeout(6000),
                credentials: "omit", redirect: "error", cache: "no-store", keepalive: true,
            });
            if (!response.ok) throw Error();
        }).catch(() => {
            if (!warned) warn("Plex could not save your watch progress.");
            warned = true;
        });
    }
    return {
        sample(video) {
            if (video.seeking || video.readyState < 2 || !Number.isFinite(video.duration) ||
                (!last && (video.paused || video.currentTime <= 0))) return;
            last = { time: video.currentTime, duration: video.duration };
            report(video.paused ? "paused" : "playing");
        },
        stop() { if (last) report("stopped"); last = null; },
    };
}
