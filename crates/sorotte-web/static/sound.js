// The video element stays the room clock. Read the selected copy in this tab
// only if the browser needs help with Dolby audio in Matroska.
const script = src => new Promise((resolve, reject) => {
    const tag = document.createElement("script");
    tag.src = src;
    tag.onload = resolve;
    tag.onerror = reject;
    document.head.append(tag);
});
let demuxer, decoder;

function native(video, codec) {
    return video.canPlayType('audio/mp4; codecs="' + codec + '"') !== "";
}

export function createSound(report) {
    let video, input, context, gain, sink, clock, label;
    let muted = false, volume = 1;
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

    function close() {
        stop();
        if (context) {
            context.onstatechange = null;
            context.close();
        }
        input?.dispose();
        input = context = gain = sink = null;
        levels();
        video = null;
        report("");
    }

    function failed(current) {
        if (video !== current) return;
        close();
        video = current;
        report("Couldn’t decode the audio here. Try Edge or another copy.");
    }

    async function schedule(anchor) {
        // Keep a short queue. Stop consuming the iterator on pause, seek,
        // rate correction, stall or source replacement, even mid-read.
        for await (const { buffer, timestamp } of sink.buffers(anchor.media)) {
            const when = anchor.time + (timestamp - anchor.media) / anchor.rate;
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
        await (demuxer ??= script("/mediabunny.js"));
        if (video !== current) return;
        const mb = window.Mediabunny;
        mb.Logging.level = mb.LogLevel.Silent;
        const source = copy.file ? new mb.BlobSource(copy.file) : new mb.UrlSource(copy.url, {
            requestInit: { credentials: "omit", redirect: "error", cache: "no-store" },
            getRetryDelay: () => null, parallelism: 1, maxCacheSize: 8 * 1024 * 1024,
            handleUnhandledError: () => failed(current),
        });
        input = new mb.Input({ source, formats: [mb.MATROSKA] });
        const track = await input.getPrimaryAudioTrack();
        const codec = await track?.getCodec();
        if (video !== current) return;
        const tag = codec === "eac3" ? "ec-3" : codec === "ac3" ? "ac-3" : null;
        if (!tag || native(current, tag)) {
            input.dispose();
            input = null;
            return;
        }
        globalThis[Symbol.for("@mediabunny/ac3:workerUrl")] = "/ac3.worker.js";
        await (decoder ??= script("/ac3.js").then(() => window.MediabunnyAc3.registerAc3Decoder()));
        if (video !== current) return;
        sink = new mb.AudioBufferSink(track);
        context = new AudioContext();
        gain = context.createGain();
        gain.connect(context.destination);
        levels();
        label = codec === "eac3" ? "E-AC-3" : "AC-3";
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
            const mkv = /\.mkv$/i;
            if (!mkv.test(copy.name) && !(copy.plex && mkv.test(new URL(copy.url).pathname))) return;
            if (native(current, "ec-3") && native(current, "ac-3")) return;
            prepare(current, copy).catch(() => failed(current));
        },
        close, stop, sync,
        enable() { context?.resume().catch(() => report("Click to resume audio.", true)); },
        get muted() { return muted; },
        set muted(value) { muted = value; levels(); },
        set volume(value) { volume = value; levels(); },
    };
}
