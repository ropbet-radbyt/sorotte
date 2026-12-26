import { createTracks } from "./tracks.js";
import { mediaScript } from "./core.js";

// The video remains the clock for every alternate audio track.
const loadDemuxer = mediaScript("/mediabunny.js");
const loadDecoder = mediaScript("/ac3.js", () => window.MediabunnyAc3.registerAc3Decoder());

function native(video, codec) {
    return video.canPlayType('audio/mp4; codecs="' + codec + '"') !== "";
}

export function createSound(report, events) {
    let video, input, context, gain, sink, clock, label;
    let muted = false, volume = 1, selection = 0;
    const tracks = createTracks(events);
    const queued = new Set();

    function levels() {
        if (!video) return;
        video.volume = volume;
        video.muted = muted || Boolean(gain);
        if (gain) gain.gain.value = muted ? 0 : volume;
    }

    function stop() {
        clock = null;
        for (const source of queued) {
            source.stop();
            source.disconnect();
        }
        queued.clear();
    }

    function nativeSound() {
        stop();
        if (context) {
            context.onstatechange = null;
            context.close();
        }
        context = gain = sink = null;
        levels();
        report("");
    }

    function close() {
        selection++;
        tracks.close();
        nativeSound();
        video = null;
        input?.dispose();
        input = null;
    }

    function failed(current, message = "Couldn’t decode the audio here. Try Edge or another copy.") {
        if (video !== current) return;
        // Setup can fail after the sink exists but before the audio context
        // is ready. Release both before the next playback observation.
        nativeSound();
        tracks.resetAudio();
        report(message);
    }

    async function schedule(anchor) {
        // Keep a short queue. Stop consuming the iterator on pause, seek,
        // rate correction, stall or source replacement, even mid-read.
        for await (const { buffer, timestamp } of sink.buffers(anchor.media)) {
            const when = anchor.time + (timestamp - anchor.media) / anchor.rate;
            if (clock !== anchor) return;
            while (clock === anchor && when - context.currentTime > 0.65) {
                await new Promise(resolve => setTimeout(resolve, 150));
            }
            if (clock !== anchor) return;
            const now = context.currentTime;
            const offset = Math.max(0, (now - when) * anchor.rate);
            if (offset >= buffer.duration) continue;
            const source = context.createBufferSource();
            source.buffer = buffer;
            source.playbackRate.value = anchor.rate;
            source.connect(gain);
            source.onended = () => queued.delete(source);
            queued.add(source);
            source.start(Math.max(now, when), offset);
        }
    }

    function sync() {
        if (!sink) return;
        if (context.state !== "running" || video.paused || video.ended || video.seeking || video.readyState < 3) {
            stop();
            return;
        }
        const media = video.currentTime, rate = video.playbackRate, time = context.currentTime;
        if (clock && clock.rate === rate &&
            Math.abs(clock.media + (time - clock.time) * rate - media) < 0.09) return;
        stop();
        const current = video;
        const anchor = clock = { media, rate, time };
        schedule(anchor).catch(() => { if (clock === anchor) failed(current); });
    }

    async function prepare(current, copy) {
        await loadDemuxer();
        if (video !== current) return;
        const mb = window.Mediabunny;
        mb.Logging.level = mb.LogLevel.Silent;
        const source = copy.file ? new mb.BlobSource(copy.file) : new mb.UrlSource(copy.url, {
            requestInit: { credentials: "omit", redirect: "error", cache: "no-store" },
            getRetryDelay: () => null, parallelism: 1, maxCacheSize: 8 * 1024 * 1024,
            handleUnhandledError: () => failed(current),
        });
        input = new mb.Input({ source, formats: [mb.MATROSKA, mb.MP4] });
        const active = input;
        // Read from the existing demuxer, independently of audio selection.
        // Never let a delayed response relabel another playlist entry.
        if (!copy.title) active.getMetadataTags().then(tags => {
            if (video === current && active === input) events.title(copy, tags.title);
        }).catch(() => {});
        const primary = await active.getPrimaryAudioTrack();
        const audio = await active.getAudioTracks();
        const entries = await Promise.all(audio.map(async track => {
            const codec = await track.getCodec();
            const language = await track.getLanguageCode();
            const name = await track.getName();
            const tag = codec === "eac3" ? "ec-3" : codec === "ac3" ? "ac-3" : null;
            const label = [language !== "und" && language, name, codec?.toUpperCase()].filter(Boolean).join(" · ");
            return { track, label, language, codec, fallback: tag && !native(current, tag) };
        }));
        if (video !== current || active !== input || !audio.length) return;
        const initial = Math.max(0, audio.indexOf(primary));
        tracks.audio(copy, entries, initial, async index => {
            const token = ++selection;
            nativeSound();
            const { track, codec, fallback } = entries[index];
            if (!fallback && index === initial) return;
            try {
                if (codec === "ac3" || codec === "eac3") {
                    globalThis[Symbol.for("@mediabunny/ac3:workerUrl")] = "/ac3.worker.js";
                    await loadDecoder();
                }
                if (!await track.canDecode()) throw Error();
                if (selection === token) decode(track, codec);
            } catch {
                if (selection === token) {
                    failed(current, "This audio track could not be decoded. Using browser audio.");
                }
            }
        });
    }

    function decode(track, codec) {
        sink = new window.Mediabunny.AudioBufferSink(track);
        context = new AudioContext();
        gain = context.createGain();
        gain.connect(context.destination);
        levels();
        label = codec === "eac3" ? "E-AC-3" : codec === "ac3" ? "AC-3" : codec.toUpperCase();
        context.onstatechange = () => {
            report(label + " audio", context.state !== "running");
            sync();
        };
        context.onstatechange();
    }

    return {
        open(current, copy) {
            video = current;
            levels();
            if (copy.youtube) return;
            tracks.open(current, copy);
            if (copy.transcoding) return;
            const container = /\.(mkv|webm|mp4|m4v)$/i;
            if (!container.test(copy.name) && !(copy.plex && container.test(new URL(copy.url).pathname))) return;
            prepare(current, copy).catch(() => {
                if (video === current && /\.mkv$/i.test(copy.name)) report("Couldn’t inspect audio tracks. Using browser audio.");
            });
        },
        close, stop, sync,
        enable() { context?.resume().catch(() => report("Click to resume audio.", true)); },
        get muted() { return muted; },
        set muted(value) { muted = value; levels(); },
        get volume() { return volume; },
        set volume(value) { volume = value; levels(); },
    };
}
