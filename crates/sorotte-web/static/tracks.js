import { matroska } from "./matroska.js";
import { mediaScript } from "./core.js";

const el = id => document.getElementById(id);
// MKV and Plex often use ISO 639-2 codes while the browser uses BCP 47.
export function languageCode(tag) {
    if (!tag || tag === "und") return "";
    try { return new Intl.Locale(tag.replaceAll("_", "-")).language; }
    catch { return ""; }
}
function seconds(text) {
    return text.trim().replace(",", ".").split(":").reduce((n, p) => n * 60 + Number(p), 0);
}
function* externalCues(text, ass) {
    text = text.replace(/\r/g, "");
    if (ass) {
        for (const line of text.split("\n")) {
            if (!/^Dialogue:/i.test(line)) continue;
            const fields = line.split(",");
            yield { start: seconds(fields[1]), end: seconds(fields[2]), text: fields.slice(9).join(",") };
        }
    } else {
        for (const block of text.split(/\n\s*\n/)) {
            const match = block.match(/^([\d:.,]+)\s*-->\s*([\d:.,]+)[^\n]*\n([\s\S]+)/m);
            if (match) yield { start: seconds(match[1]), end: seconds(match[2]), text: match[3] };
        }
    }
}
function nativeCue({ start, end, text }, vtt = false) {
    if (!Number.isFinite(start) || !Number.isFinite(end) || end <= Math.max(0, start)) return;
    // WebVTT already escapes its text for the native cue parser.
    if (!vtt) {
        text = text.replace(/\{[^}]*\}/g, "").replace(/\\[Nn]/g, "\n").replace(/\\h/g, " ")
            .replaceAll("&", "&amp;");
    }
    text = text.replace(/<[^>]*>/g, "").replaceAll("<", "&lt;").trim();
    if (text) return new VTTCue(Math.max(0, start), end, text);
}
// Matroska stores the raw PGS segments without the 10-byte SUP timestamp.
export function packetize(packets) {
    const chunks = [];
    for (const [time, packet] of packets) {
        for (let i = 0; i + 3 <= packet.length;) {
            const end = i + 3 + 256 * packet[i + 1] + packet[i + 2];
            if (end > packet.length) throw Error("Truncated PGS packet");
            const header = new Uint8Array(10);
            header.set([0x50, 0x47]);
            new DataView(header.buffer).setUint32(2, Math.round(time * 90000));
            chunks.push(header, packet.subarray(i, end));
            i = end;
        }
    }
    return new Blob(chunks).arrayBuffer();
}

function bitmap(video, entry) {
    const canvas = document.createElement("canvas");
    canvas.className = "pgs";
    video.after(canvas);
    function resize() {
        canvas.style.top = video.offsetTop + "px";
        canvas.style.height = video.clientHeight + "px";
    }
    const observer = new ResizeObserver(resize);
    observer.observe(video);
    resize();
    let renderer, closed = false, timer, generation = 0;
    const packets = new Map();
    async function render() {
        const version = ++generation;
        try {
            const { PgsRenderer } = await import("/libpgs.js");
            const bytes = entry.sup ? entry.sup.slice(0) : await packetize([...packets.values()].sort(([a], [b]) => a - b));
            if (closed || version !== generation) return;
            renderer ??= new PgsRenderer({ video, canvas, mode: "workerWithoutOffscreenCanvas", workerUrl: "/libpgs.worker.js" });
            // libpgs caches index zero before the first draw. Invalidate it
            // for the first caption and every replacement of the seek window.
            renderer.renderAtTimestamp(-1);
            await renderer.loadFromBuffer(bytes);
            if (!closed) renderer.renderAtTimestamp(video.currentTime);
        } catch {
            if (!closed) el("notice").textContent = "Couldn’t render this bitmap subtitle.";
        }
    }
    if (entry.sup) render();
    return {
        add({ start, packet }) {
            for (const [key, [time]] of packets) {
                if (Math.abs(time - video.currentTime) > 60) packets.delete(key);
            }
            if (packets.size >= 512) packets.delete(packets.keys().next().value);
            // A display set may span multiple blocks with identical timestamps.
            packets.set(packet, [start, packet]);
            clearTimeout(timer);
            timer = setTimeout(render, 50);
        },
        close() {
            closed = true;
            observer.disconnect();
            clearTimeout(timer);
            renderer?.dispose();
            canvas.remove();
        },
    };
}

const loadLibass = mediaScript("/subtitles-octopus.js");

function timestamp(time) {
    const cs = Math.max(0, Math.round(time * 100));
    const two = n => String(n).padStart(2, "0");
    return Math.floor(cs / 360000) + ":" + two(Math.floor(cs / 6000) % 60) + ":" +
        two(Math.floor(cs / 100) % 60) + "." + two(cs % 100);
}

// libass-wasm 4.1.0 resets the canvas even on a repeated ResizeObserver
// notification. Resetting the bitmap loses the current cue because the
// worker only sends a new frame when the subtitle or render size changes.
function preserveStyledCue(renderer) {
    const { canvas, canvasParent, resize, video } = renderer;
    renderer.resize = (...args) => {
        if (!renderer.video) return; // delayed resize after disposal
        if (!args.length) {
            const { width, height, x, y } = renderer.getVideoPosition();
            if (canvas.style.width === width + "px" && canvas.style.height === height + "px") {
                const offset = canvasParent.getBoundingClientRect().top - video.getBoundingClientRect().top;
                canvas.style.top = y - offset + "px";
                canvas.style.left = x + "px";
                return;
            }
        }
        resize(...args);
    };
}

// Use the original ASS script header, style names, layers, timing and override
// tags. Plain cues stay available as a fallback if the worker cannot start.
function styled(video, entry) {
    let renderer, closed = false, timer;
    const urls = [];
    const content = () => entry.assHeader + "\n" + (entry.dialogue || []).join("\n");
    function close() {
        closed = true;
        clearTimeout(timer);
        renderer?.dispose();
        renderer = null;
        urls.splice(0).forEach(url => URL.revokeObjectURL(url));
    }
    function fallback() {
        if (closed) return;
        close();
        entry.track.mode = "showing";
        el("notice").textContent = "Styled subtitles are unavailable. Showing plain text.";
    }
    Promise.all([loadLibass(), entry.fonts?.()]).then(([, fonts]) => {
        if (closed) return;
        for (const font of fonts || []) urls.push(URL.createObjectURL(new Blob([font])));
        renderer = new window.SubtitlesOctopus({
            video, subContent: content(), workerUrl: "/subtitles-octopus-worker.js",
            fonts: urls, maxRenderHeight: 1080, libassMemoryLimit: 32,
            onReady() {
                if (closed) return;
                entry.track.mode = "hidden";
                renderer.setCurrentTime(video.currentTime);
            },
            // The worker disposes itself on failure.
            onError() { renderer = null; fallback(); },
        });
        preserveStyledCue(renderer);
    }).catch(fallback);
    return {
        close,
        update() {
            clearTimeout(timer);
            timer = setTimeout(() => {
                if (!renderer) return;
                renderer.setTrack(content());
                renderer.setCurrentTime(video.currentTime);
            }, 40);
        },
    };
}

export function createTracks({ preference, remember }) {
    const audio = el("audioTrack"), subtitles = el("subtitleTrack");
    let video, controller, selected, defaultAudio, style, picker;
    function close() {
        controller?.abort();
        style?.close();
        style = null;
        video = selected = null;
        el("tracks").hidden = true;
        audio.onchange = subtitles.onchange = null;
        audio.replaceChildren(new Option("Browser default", "0"));
        audio.disabled = true;
        subtitles.replaceChildren(new Option("Off", ""));
    }
    function open(current, copy) {
        close();
        video = current;
        controller = new AbortController();
        const { signal } = controller;
        const options = [];
        let subtitleChoice = 0;
        // Reopening this copy replaces the element and all its TextTracks.
        // Only carry source data on the open media, never on a playlist row.
        const captions = copy.captions ??= { files: [] };
        el("tracks").hidden = false;
        function append(entry) {
            options.push(entry);
            subtitles.add(new Option(entry.label, String(options.length)));
        }
        function select() {
            style?.close();
            style = null;
            if (selected) {
                selected.loading = null;
                selected.track.mode = "disabled";
            }
            selected = null;
            const entry = options[Number(subtitles.value) - 1];
            if (!entry) return;
            entry.track.mode = "showing";
            selected = entry;
            if (entry.assHeader) style = styled(current, entry);
            if (entry.pgs) style = bitmap(current, entry);
            if (entry.load) {
                const loading = entry.loading = Symbol();
                entry.seen ??= new Set();
                entry.load(current, entry, cue => {
                    if (cue.packet) return style?.add(cue);
                    const key = JSON.stringify(cue);
                    if (!entry.seen.has(key)) {
                        entry.seen.add(key);
                        const native = nativeCue(cue);
                        if (native) entry.track.addCue(native);
                        if (cue.fields && entry.assHeader) {
                            const [, layer, ...rest] = cue.fields;
                            (entry.dialogue ??= []).push("Dialogue: " + [layer, timestamp(cue.start),
                                timestamp(cue.end), ...rest].join(","));
                            style?.update();
                        }
                    }
                }, () => !signal.aborted && entry.loading === loading)
                    .catch(() => {
                        if (!signal.aborted && entry.loading === loading) el("notice").textContent = "Couldn’t read this subtitle index. Try an external subtitle file.";
                    });
            }
        }
        subtitles.onchange = () => {
            ++subtitleChoice;
            select();
            captions.active = selected?.source;
            captions.off = !selected;
            if (!selected || languageCode(selected.language)) remember("subtitleLanguage", languageCode(selected?.language));
        };
        function attachExternal(source) {
            const { label, sup, text, ass } = source;
            // addTextTrack is irreversible and also queues a native addtrack
            // event. Don't expose a file in the picker until a cue is usable.
            let track;
            if (sup) track = current.addTextTrack("subtitles", label);
            else {
                const vtt = /^\uFEFF?WEBVTT(?:\s|$)/.test(text);
                for (const cue of externalCues(text, ass)) {
                    const native = nativeCue(cue, vtt);
                    if (!native) continue;
                    track ??= current.addTextTrack("subtitles", label);
                    track.addCue(native);
                }
                if (!track) throw Error();
            }
            track.mode = "disabled";
            append({ label, track, source, pgs: Boolean(sup), sup, assHeader: ass ? text : null });
            if (captions.active === source) {
                subtitles.value = String(options.length);
                select();
            }
        }
        for (const source of captions.files) attachExternal(source);
        function addEmbedded(entry, source) {
            entry.source = source;
            entry.track.mode = "disabled";
            append(entry);
            if (selected || captions.off) return;
            const matches = captions.active ? captions.active === source :
                languageCode(entry.language) && languageCode(entry.language) === preference("subtitleLanguage");
            if (matches) {
                subtitles.value = String(options.length);
                select();
            }
        }
        // Native, indexed and external tracks can arrive in different
        // orders on replay. The combined menu index is not a track ID.
        let nativeIndex = 0;
        const addNative = track => {
            if (!["captions", "subtitles"].includes(track.kind) || options.some(entry => entry.track === track)) return;
            addEmbedded({ label: track.label || track.language || "Subtitles", language: track.language, track },
                track.id ? "native:" + track.id : "ordinal:" + ++nativeIndex);
        };
        for (const track of current.textTracks) addNative(track);
        current.textTracks.addEventListener("addtrack", e => addNative(e.track), { signal });
        // Opening the original part while Plex is converting it can retire
        // an active HLS session. Use Plex output or an external file instead.
        if (!copy.transcoding && (/\.mkv$/i.test(copy.name) || (copy.plex && /\.mkv$/i.test(new URL(copy.url).pathname)))) {
            matroska(copy, signal).then(entries => {
                if (signal.aborted) return;
                for (const entry of entries) {
                    entry.track = current.addTextTrack("subtitles", entry.label, entry.language);
                    addEmbedded(entry, "mkv:" + entry.id);
                }
            }).catch(() => { /* External and native tracks remain available. */ });
        }
        // The input survives a player replacement, including while the
        // system file picker is still open. Check ownership before any read.
        el("subtitleFile").onclick = () => { picker = signal; };
        el("subtitleFile").oncancel = () => { picker = null; };
        el("addSubtitle").onclick = () => el("subtitleFile").click();
        el("subtitleFile").onchange = async event => {
            const file = event.target.files[0];
            event.target.value = "";
            const owner = picker;
            picker = null;
            if (!file || signal.aborted || (owner && owner !== signal)) return;
            const choice = ++subtitleChoice;
            try {
                const bitmap = /\.sup$/i.test(file.name);
                if (file.size > (bitmap ? 64 : 8) * 1024 * 1024) throw Error();
                const source = { label: file.name, ass: /\.(ass|ssa)$/i.test(file.name) };
                if (bitmap) {
                    source.sup = await file.arrayBuffer();
                    if (new DataView(source.sup).getUint16(0) !== 0x5047) throw Error();
                } else {
                    source.text = await file.text();
                }
                if (signal.aborted) return;
                attachExternal(source);
                captions.files.push(source);
                // Keep a slow file available in the menu, but respect any
                // newer file selection or explicit switch to Off.
                if (choice !== subtitleChoice) return;
                captions.active = source;
                captions.off = false;
                subtitles.value = String(options.length);
                select();
            } catch {
                if (!signal.aborted && choice === subtitleChoice) {
                    el("notice").textContent = "Choose an SRT, VTT, ASS or SSA file up to 8 MB, or a SUP file up to 64 MB.";
                }
            }
        };
    }
    return {
        open, close,
        audio(copy, entries, initial, choose) {
            if (!video) return;
            defaultAudio = initial;
            audio.replaceChildren(...entries.map((entry, index) =>
                new Option(entry.label || "Track " + (index + 1), String(index))));
            const language = preference("audioLanguage");
            const preferred = entries.findIndex(entry => language && languageCode(entry.language) === language);
            const fallback = preferred >= 0 ? preferred : initial;
            audio.selectedIndex = entries[copy.audioIndex] ? copy.audioIndex : fallback;
            audio.disabled = entries.length < 2;
            audio.onchange = () => {
                copy.audioIndex = audio.selectedIndex;
                const language = languageCode(entries[audio.selectedIndex].language);
                if (language) remember("audioLanguage", language);
                choose(audio.selectedIndex);
            };
            choose(audio.selectedIndex);
        },
        resetAudio() { audio.selectedIndex = defaultAudio; },
    };
}
