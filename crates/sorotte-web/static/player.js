import { createSound } from "./sound.js";

// Only the server supplies a playback target. Media events are observations,
// never implicit play/pause requests from this tab.
const now = () => performance.now() / 1000;
const action = { pause: 1, play: 2, seek: 3, rate: 4, degraded: 5 };

export const formatTime = seconds => {
    const n = Math.max(0, Math.floor(seconds || 0));
    const two = value => String(value).padStart(2, "0");
    return (n >= 3600 ? Math.floor(n / 3600) + ":" : "") +
        two(Math.floor(n / 60) % 60) + ":" + two(n % 60);
};

export async function createPlayer(video, events) {
    const { instance } = await WebAssembly.instantiateStreaming(fetch("/player.wasm"));
    const core = instance.exports;
    const sound = createSound(events.sound);
    let media = null;
    let target = null;
    let epoch = 0;
    let restarts = 0;
    let timer = 0;
    let blocked = false;
    let loaded = false;
    let waiting = false;
    let lastCorrection = -Infinity;

    function position() {
        return target ? target.position + (target.paused ? 0 : now() - target.at) : 0;
    }

    function reject(id, error, captured) {
        if (captured !== epoch || error.name === "AbortError") return;
        core.failed(id, now());
        if (error.name === "NotAllowedError") {
            blocked = true;
            events.blocked(true);
        } else {
            events.warn("Playback failed. Try another video or audio track.");
        }
    }

    function drain() {
        // Dispatch records the command ID. Only a later sample confirms success.
        for (let tag; (tag = core.action()) !== 0;) {
            const value = core.argument();
            const id = core.dispatch();
            const captured = epoch;
            try {
                switch (tag) {
                    case action.pause: video.pause(); break;
                    case action.play:
                        video.play().catch(error => reject(id, error, captured));
                        break;
                    case action.seek:
                        video.currentTime = Math.min(video.duration, value);
                        break;
                    case action.rate: video.playbackRate = value; break;
                    case action.degraded:
                        events.warn("The player could not catch up. Seek to retry.");
                        break;
                }
            } catch (error) {
                reject(id, error, captured);
            }
        }
    }

    function observe() {
        if (!loaded || !target || blocked) return;
        let ahead = 0;
        for (let i = 0; i < video.buffered.length; i++) {
            if (video.buffered.start(i) <= video.currentTime && video.currentTime <= video.buffered.end(i)) {
                ahead = video.buffered.end(i) - video.currentTime;
                break;
            }
        }
        const buffering = !video.seeking && !video.paused && (waiting || video.readyState < 3);
        const flags = Number(video.paused) | (video.seeking ? 2 : 0) | (buffering ? 4 : 0);
        core.sample(now(), video.currentTime, flags, video.playbackRate, restarts, ahead);
        drain();
        if (waiting) sound.stop();
        else sound.sync();
        events.update(video, video.ended ? "Ended" : video.seeking ? "Seeking" :
            buffering ? "Buffering" : video.paused ? "Paused" : "Playing");
    }

    function align(seek, pauseChanged = false) {
        if (!target || !loaded) return;
        if (target.paused) {
            blocked = false;
            events.blocked(false);
        }
        if (blocked) return;
        const desired = Math.min(position(), video.duration);
        const drift = Math.abs(desired - video.currentTime);
        // Reuse the same revision on ordinary heartbeats. The coordinator owns
        // correction during a load, a seek, or buffer recovery.
        // A pause can arrive late from another player. Settle on the paused
        // frame even when the last seek was recent. Allow more jitter during play.
        const settle = pauseChanged || (target.paused && !video.seeking);
        if (!seek && drift > (settle ? 0.18 : 0.8) &&
            (settle || now() - lastCorrection > 4) && core.can_correct()) seek = true;
        if (seek) lastCorrection = now();
        core.room(now(), desired, target.paused, seek);
        drain();
        observe();
    }

    function reset() {
        epoch++;
        restarts = 0;
        lastCorrection = -Infinity;
        blocked = false;
        waiting = false;
        sound.stop();
        video.pause();
        video.playbackRate = 1;
        core.reset(Boolean(media?.plex));
        events.blocked(false);
    }

    function suspend() {
        target = null;
        reset();
        clearInterval(timer);
    }

    function unload() {
        reset();
        sound.close();
        clearInterval(timer);
        loaded = false;
        video.removeAttribute("src");
        video.load();
        if (media?.file) URL.revokeObjectURL(media.url);
        media = null;
    }

    function startSampling() {
        clearInterval(timer);
        timer = setInterval(observe, 100);
        align(Math.abs(position() - video.currentTime) > 0.18);
    }

    function open(selection) {
        unload();
        media = selection;
        // Replace the element so queued events from a previous source cannot
        // complete the new load or make it appear to have failed.
        const next = video.cloneNode(false);
        video.replaceWith(next);
        video = next;
        reset();
        next.hidden = false;
        const listen = (type, handler) => next.addEventListener(type, () => {
            if (next === video && media === selection) handler();
        });
        function fail() {
            unload();
            events.error("This browser could not play that video. Try a different file or a compatible Plex version.", selection);
        }
        listen("error", fail);
        listen("loadeddata", () => {
            if (loaded) return;
            if (!next.videoWidth || !Number.isFinite(next.duration) || next.duration <= 0) return fail();
            loaded = true;
            events.loaded(selection, next);
            if (target) startSampling();
        });
        listen("waiting", () => { waiting = true; sound.stop(); });
        listen("pause", sound.stop);
        listen("seeking", sound.stop);
        listen("ratechange", sound.sync);
        listen("canplay", () => { waiting = false; });
        listen("playing", () => { waiting = false; restarts++; observe(); });
        listen("seeked", () => { if (!next.paused) restarts++; observe(); });
        listen("ended", () => events.ended(next));
        listen("click", events.toggle);
        next.src = selection.url;
        sound.open(next, selection);
    }

    return {
        open, unload, suspend, sound,
        get selection() { return media; },
        get media() { return loaded ? media : null; },
        get video() { return video; },
        get target() { return target; },
        position,
        enable() {
            reset();
            if (target) startSampling();
        },
        receive(state, delay) {
            const first = !target;
            const pauseChanged = target?.paused !== state.paused;
            target = { paused: state.paused, position: state.position + (state.paused ? 0 : delay),
                revision: state.sorotteTransportRevision, at: now() };
            if (loaded) {
                if (first) startSampling();
                else align(Boolean(state.doSeek), pauseChanged);
            }
        },
    };
}
