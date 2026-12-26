// Convert observations from the isolated YouTube player into the media
// interface used by player.js. No player events become room commands.
const ended = 0, playing = 1, buffering = 3, cued = 5, unstarted = -1;

function explain(code) {
    switch (code) {
        case 100: return "This YouTube video is private or unavailable.";
        case 101: case 150: return "The owner has disabled embedded playback for this YouTube video.";
        case 153: return "YouTube could not verify this player. Check the browser’s referrer settings.";
        case "changed": return "YouTube switched videos. Retry to return to the room selection.";
        default: return "YouTube could not load this video. Check whether your browser allows embedded YouTube videos.";
    }
}

export function createYouTube(videoId, events, { language = "en", captions = "en" } = {}) {
    const frame = document.createElement("iframe");
    const origin = document.querySelector('meta[name="sorotte-player"]').content;
    frame.title = "YouTube video";
    frame.id = "youtubePlayer";
    frame.allow = "autoplay; encrypted-media; fullscreen";
    frame.referrerPolicy = "no-referrer";
    const { port1: port, port2 } = new MessageChannel();
    const send = (command, value) => port.postMessage({ command, value });
    let state = unstarted, duration = 0, time = 0, fraction = 0, rate = 1;
    let cue = null, seekingUntil = 0, desired = 0, visible = false;
    const visibility = new IntersectionObserver(([entry]) => {
        visible = entry.intersectionRatio > 0.5 && entry.boundingClientRect.width >= 200 &&
            entry.boundingClientRect.height >= 200;
    }, { threshold: [0, 0.5, 0.51, 1] });
    visibility.observe(frame);
    const timeout = setTimeout(() => events.error(explain("timeout")), 20000);
    port.onmessage = ({ data }) => {
        if (data.type === "error") return events.error(explain(data.code));
        if (data.type === "blocked") return events.blocked();
        if (data.type !== "sample" || !Number.isFinite(data.time) || data.time < 0 ||
            !Number.isFinite(data.duration) || data.duration <= 0 || !Number.isFinite(data.rate)) return;
        const first = !duration, previous = state;
        ({ state, duration, time, rate } = data);
        fraction = Number.isFinite(data.fraction) ? data.fraction : 0;
        if (state !== cued && state !== unstarted) cue = null;
        if (Math.abs(time - desired) < 0.25) seekingUntil = 0;
        if (first) {
            clearTimeout(timeout);
            events.loaded();
        }
        if (typeof data.title === "string" && data.title && data.title !== frame.title &&
            data.title !== "YouTube video player") {
            frame.title = data.title.slice(0, 256);
            events.title(frame.title);
        }
        if (state === playing && previous !== playing) events.playing();
        else if (!first) events.sample();
        if (state === ended && previous !== ended) events.ended();
    };
    frame.onload = () => {
        frame.onload = null;
        frame.contentWindow.postMessage({ id: videoId, language, captions }, origin, [port2]);
    };
    frame.src = origin + "/youtube-player";
    document.getElementById("video").after(frame);

    return {
        destroy() {
            clearTimeout(timeout);
            visibility.disconnect();
            frame.onload = null;
            port.close();
            frame.remove();
        },
        get paused() { return state !== playing && state !== buffering; },
        get ended() { return state === ended; },
        get duration() { return duration; },
        get currentTime() { return cue ?? time; },
        set currentTime(value) {
            // seekTo starts an unstarted video. Remember the start position
            // until the room actually plays, including for a late paused join.
            if (state === cued || state === unstarted) {
                cue = value;
                return;
            }
            desired = value;
            seekingUntil = performance.now() + 1600;
            send("seek", value);
        },
        get seeking() { return performance.now() < seekingUntil; },
        get readyState() { return state === buffering ? 2 : 4; },
        get buffered() {
            return { length: 1, start: () => 0, end: () => duration * fraction };
        },
        get playbackRate() { return rate; },
        set playbackRate(value) { send("rate", value); },
        set volume(value) { send("volume", value); },
        set muted(value) { send("muted", value); },
        async play() {
            if (!visible || document.hidden) throw new DOMException("Show the player to play", "NotAllowedError");
            send("play", cue);
        },
        pause() { if (duration) send("pause"); },
    };
}
