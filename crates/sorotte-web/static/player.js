import { loadCore } from "./core.js";
import { transcode } from "./plex-playback.js";
import { createSound } from "./sound.js";
import { createYouTube } from "./youtube.js";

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
    let element = video;
    const core = await loadCore();
    const sound = createSound(events.sound, events);
    let media = null;
    let target = null;
    let epoch = 0;
    let restarts = 0;
    let timer = 0, stopStream;
    let blocked = false;
    let reportedBlock = false;
    let loaded = false;
    let waitingAt = null;
    let wasBuffering = false;
    let holdingStart = false;
    let recovery = null;
    let stalledAt = null, stableAt = null, retried = false, lastTime = null;

    function canSeek() {
        return media.youtube || video.seekable.length > 0;
    }

    function showRecovery(needed) {
        if (needed && recovery === "reload") return;
        const state = !needed ? null : video.seeking ? "seeking" : canSeek() ? "ready" : "unseekable";
        if (recovery === state) return;
        recovery = state;
        events.recovery(state);
    }

    function position() {
        return target ? core.room_position(now()) : 0;
    }

    // Personal offsets can place the requested frame outside this
    // file. Hold the boundary without pausing or advancing the room.
    function holdBoundary() {
        const desired = position();
        holdingStart = desired === 0 && !target.paused;
        if (!holdingStart && !(video.ended && desired >= video.duration - 0.05)) return false;
        if (!video.paused) video.pause();
        if (holdingStart && video.currentTime > 0 && !video.seeking) video.currentTime = 0;
        sound.stop();
        // Report a held decoder to People even when this shorter copy
        // cannot end the room. Only finishPlayback can request completion.
        if (!video.seeking) {
            // The boundary is the correct local frame for this room time.
            // There is nowhere else for a viewer to jump to.
            showRecovery(false);
            sample(false, 0);
        }
        events.update(video, holdingStart ? "Waiting for offset" : "Ended");
        return true;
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
                    case action.pause:
                        // Pausing an already cued embed discards the pending
                        // seek when a blocked viewer enables playback.
                        if (!video.paused) video.pause();
                        break;
                    case action.play:
                        video.play().catch(error => reject(id, error, captured));
                        break;
                    case action.seek:
                        if (media?.youtube) core.embed_seek();
                        video.currentTime = Math.min(video.duration, value);
                        break;
                    case action.rate: video.playbackRate = value; break;
                    case action.degraded:
                        showRecovery(true);
                        break;
                }
            } catch (error) {
                reject(id, error, captured);
            }
        }
    }

    // A seek may never deliver seeked, canplay or even error. This clock
    // belongs to this decoder, independent of the room's pause policy.
    function watchMedia() {
        if (!target || blocked || holdingStart || video.ended || document.hidden) {
            stalledAt = lastTime = null;
            return;
        }
        const t = now();
        // A healthy readyState is insufficient if the timeline stops
        // advancing. A paused room, by contrast, can hold a frame forever.
        const frozen = !target.paused && !video.paused && lastTime === video.currentTime;
        lastTime = video.currentTime;
        const stuck = !loaded || video.seeking || frozen || video.readyState < 2 ||
            (!target.paused && (waitingAt !== null || video.readyState < 3));
        if (!stuck) {
            stalledAt = null;
            stableAt ??= t;
            if (t - stableAt >= 2) retried = false;
            if (recovery === "reload") showRecovery(false);
            return;
        }
        stableAt = null;
        stalledAt ??= t;
        const elapsed = t - stalledAt;
        if (elapsed >= 3 && recovery !== "reload") {
            recovery = "reload";
            events.recovery(recovery);
        }
        if (elapsed >= 8 && !retried) reloadMedia();
    }

    function reloadMedia() {
        const copy = media;
        // unload revokes a local blob URL. Recreate it, retaining the file,
        // external subtitles and track choices. HLS gets a new session.
        const replacement = copy.file ? { ...copy, url: URL.createObjectURL(copy.file) } : copy;
        open(replacement, true);
        events.update(video, "Reloading video…");
    }

    function watchYouTube() {
        if (!loaded || !target || blocked) return;
        if (target.paused || document.hidden || video.ended || holdingStart) {
            core.reset_watch(false);
            return;
        }
        const playing = !video.paused && !video.seeking && video.readyState >= 3;
        const decision = core.watch_embed(now(), video.currentTime, playing);
        if (!decision) return;

        const selection = media;
        if (decision === 2) {
            unload();
            events.error("YouTube stopped sending video. Retry here or open this room in another browser.", selection);
        } else {
            // Recreate the isolated player. startSampling asks the shared
            // coordinator for the latest position, including time spent waiting.
            open(selection, true);
            events.warn("YouTube stalled. Reloading this video…");
        }
    }

    function sample(buffering, ahead) {
        const flags = Number(video.paused) | (video.seeking ? 2 : 0) | (buffering ? 4 : 0) |
            (video.ended ? 16 : 0) | (canSeek() ? 0 : 32) |
            (holdingStart ? 64 : 0);
        core.sample(now(), video.currentTime, flags, video.playbackRate, restarts, ahead);
        // A background tab's next poll can be later than the room's pause
        // debounce. Send both transitions as soon as the core observes them.
        if (buffering !== wasBuffering) {
            wasBuffering = buffering;
            events.bufferingChanged();
        }
    }

    function resumedAfterWait() {
        return waitingAt !== null && !video.paused && !video.seeking && video.readyState >= 3 &&
            video.currentTime > waitingAt + 0.01;
    }

    function observe() {
        if (!loaded || !target) return;
        const held = holdingStart;
        if (holdBoundary()) return;
        if (held) return align(true);
        if (blocked) {
            showRecovery(false);
            if (!reportedBlock) core.sample(now(), video.currentTime, 9, 1, restarts, 0);
            reportedBlock = true;
            return;
        }
        reportedBlock = false;
        let ahead = 0;
        for (let i = 0; i < video.buffered.length; i++) {
            if (video.buffered.start(i) <= video.currentTime && video.currentTime <= video.buffered.end(i)) {
                ahead = video.buffered.end(i) - video.currentTime;
                break;
            }
        }
        // A queued waiting event can outlive the stall. The decoder may
        // already be playing again, with no further canplay event to follow.
        if (resumedAfterWait() || (video.paused && !video.seeking && video.readyState >= 3)) waitingAt = null;
        const buffering = !video.seeking && !video.ended && (waitingAt !== null || video.readyState < 3);
        sample(buffering, ahead);
        drain();
        // A seek can be accepted long before the decoder has caught up.
        if (recovery && recovery !== "reload") {
            const aligned = !buffering && !video.seeking && video.paused === target.paused &&
                Math.abs(position() - video.currentTime) <= 0.35;
            showRecovery(!aligned);
        }
        if (waitingAt !== null) sound.stop();
        else sound.sync();
        events.update(video, video.ended ? "Ended" : video.seeking ? "Seeking" :
            buffering ? "Buffering" : video.paused ? "Paused" : "Playing");
    }

    function align(seek, pauseChanged = false) {
        if (!target || !loaded || holdBoundary()) return;
        if (target.paused) {
            blocked = false;
            events.blocked(false);
        }
        if (blocked) return;
        const desired = Math.min(position(), video.duration);
        if (core.before_offset(video.currentTime) && !video.seeking) video.currentTime = desired;
        const settle = !video.seeking && (pauseChanged || target.paused);
        const playing = !video.paused && !video.seeking && video.readyState >= 3;
        const rate = core.align(now(), desired, video.currentTime, target.paused, seek, settle, playing);
        if (rate > 0) video.playbackRate = rate;
        drain();
        observe();
    }

    function reset({ retryBlocked = false, detach = false } = {}) {
        epoch++;
        core.reset_watch(false);
        restarts = 0;
        holdingStart = blocked = reportedBlock = false;
        lastTime = waitingAt = stalledAt = stableAt = null;
        wasBuffering = false;
        showRecovery(false);
        sound.stop();
        // A blocked embed may still be cued. Sending pause before retrying
        // can asynchronously replace the new cue with the old position.
        if (!retryBlocked || !video.paused) video.pause();
        video.playbackRate = 1;
        if (media && !detach) events.attach(media);
        events.blocked(false);
    }

    function suspend() {
        target = null;
        reset({ detach: true });
        clearInterval(timer);
    }

    function unload() {
        stopStream?.();
        stopStream = null;
        reset({ detach: true });
        if (media) events.detach();
        sound.close();
        clearInterval(timer);
        loaded = false;
        if (media?.youtube) {
            video.destroy();
            video = element;
        } else {
            video.removeAttribute("src");
            video.load();
        }
        element.hidden = true;
        if (media?.file) URL.revokeObjectURL(media.url);
        media = null;
    }

    function startSampling() {
        clearInterval(timer);
        // The iframe already delivers a sample every 100 ms. Feed that
        // observation straight to the coordinator and UI. Only the stall
        // watchdog needs an independent clock if messages stop entirely.
        timer = setInterval(media.youtube ? watchYouTube : () => {
            observe();
            watchMedia();
        }, 100);
        align(Math.abs(position() - video.currentTime) > 0.18);
    }

    function open(selection, retrying = false) {
        unload();
        media = selection;
        retried = retrying;
        if (selection.youtube) {
            core.reset_watch(!retrying);
            const active = () => media === selection && video === embed;
            const embed = createYouTube(selection.youtube, {
                loaded() {
                    if (!active()) return;
                    loaded = true;
                    if (retrying) events.warn("");
                    events.loaded(selection, embed);
                    if (target) startSampling();
                },
                sample() { if (active()) observe(); },
                title(text) { if (active()) events.title(selection, text); },
                playing() {
                    if (!active()) return;
                    restarts++;
                    blocked = false;
                    events.blocked(false);
                    if (!target) embed.pause();
                    else align(false);
                },
                blocked() {
                    if (!active() || !target || target.paused) return;
                    blocked = true;
                    events.blocked(true);
                },
                ended() { if (active()) events.ended(embed); },
                error(message) {
                    if (!active()) return;
                    unload();
                    events.error(message, selection);
                },
            }, { language: events.preference("youtubeLanguage"), captions: events.preference("youtubeCaptions") });
            video = embed;
            reset();
            sound.open(embed, selection);
            return;
        }
        // Replace the element so queued events from a previous source cannot
        // complete the new load or make it appear to have failed.
        const next = video.cloneNode(false);
        video.replaceWith(next);
        element = video = next;
        reset();
        next.hidden = false;
        const listen = (type, handler) => next.addEventListener(type, () => {
            if (next === video && media === selection) handler();
        });
        function fail() {
            if (loaded && target && !retried && (video.seeking || waitingAt !== null)) {
                reloadMedia();
                return;
            }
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
        listen("waiting", () => { waitingAt = next.currentTime; sound.stop(); observe(); });
        // Media events can still arrive while a background poll is throttled.
        listen("timeupdate", () => { if (resumedAfterWait()) observe(); });
        listen("pause", sound.stop);
        listen("seeking", sound.stop);
        listen("ratechange", sound.sync);
        listen("canplay", () => {
            if (waitingAt === null) return;
            waitingAt = null;
            observe();
        });
        listen("playing", () => { waitingAt = null; restarts++; observe(); });
        listen("seeked", () => {
            if (next.readyState >= 3) waitingAt = null;
            if (!next.paused) restarts++;
            observe();
        });
        listen("ended", () => events.ended(next));
        listen("click", events.toggle);
        if (selection.transcoding) {
            stopStream = transcode(next, selection, () => { if (next === video && media === selection) fail(); });
        } else next.src = selection.url;
        // The replacement can hang even before its first loadeddata.
        if (retrying && target) timer = setInterval(watchMedia, 250);
        sound.open(next, selection);
    }

    return {
        open, unload, suspend, sound, drain,
        rejoin() {
            if (recovery === "reload" && media && !media.youtube && target) return reloadMedia();
            if (!recovery || !loaded || !target || blocked) return;
            // Refresh seekability before forcing local alignment. The room
            // clock includes the personal offset. No room command is sent.
            observe();
            if (recovery !== "ready") return;
            core.reset_watch(false);
            align(true);
        },
        realign() {
            if (!loaded || !target) return;
            // Positions before a positive offset all project to room zero.
            // Move the physical player even at this clamped boundary.
            video.currentTime = Math.min(position(), video.duration);
            observe();
            align(true);
        },
        get selection() { return media; },
        get media() { return loaded ? media : null; },
        get video() { return video; },
        get target() { return target; },
        atRoomEnd() { return target && core.canonical_position(now()) >= video.duration; },
        position,
        enable() {
            reset({ retryBlocked: blocked && Boolean(media?.youtube) });
            if (target) startSampling();
        },
        receive(state) {
            const first = !target;
            const pauseChanged = target?.paused !== state.paused;
            target = state;
            if (state.doSeek || pauseChanged) core.reset_watch(false);
            if (loaded) {
                if (first) startSampling();
                else align(Boolean(state.doSeek), pauseChanged);
            }
        },
    };
}
