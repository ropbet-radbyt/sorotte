import { matroska } from "./matroska.js";

const el = id => document.getElementById(id);
function remember(key, value) {
    try { localStorage.setItem("sorotte." + key, value); } catch { /* Tab only. */ }
}
function preference(key) {
    try { return localStorage.getItem("sorotte." + key); } catch { return null; }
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
function addCue(track, { start, end, text }) {
    if (!Number.isFinite(start) || !Number.isFinite(end) || end <= Math.max(0, start)) return;
    // Plain text only, including for ASS. Never evaluate markup or load fonts.
    text = text.replace(/\{[^}]*\}/g, "").replace(/\\[Nn]/g, "\n").replace(/\\h/g, " ")
        .replace(/<[^>]*>/g, "").replaceAll("&", "&amp;").replaceAll("<", "&lt;");
    if (text.trim()) track.addCue(new VTTCue(Math.max(0, start), end, text.trim()));
}
export function createTracks() {
    const audio = el("audioTrack"), subtitles = el("subtitleTrack");
    let video, controller, selected, defaultAudio;
    function close() {
        controller?.abort();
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
        el("tracks").hidden = false;
        function append(entry) {
            options.push(entry);
            subtitles.add(new Option(entry.label, String(options.length)));
        }
        function select() {
            if (selected) selected.track.mode = "disabled";
            selected = null;
            const entry = options[Number(subtitles.value) - 1];
            if (!entry) return;
            entry.track.mode = "showing";
            selected = entry;
            if (entry.load && !entry.started) {
                entry.started = true;
                entry.seen ??= new Set();
                entry.load(current, entry, cue => {
                    const key = JSON.stringify(cue);
                    if (!entry.seen.has(key)) {
                        entry.seen.add(key);
                        addCue(entry.track, cue);
                    }
                }, () => !signal.aborted && selected === entry)
                    .catch(() => {
                        if (!signal.aborted) el("notice").textContent = "Couldn’t read this subtitle index. Try an external subtitle file.";
                    }).finally(() => { entry.started = false; });
            }
        }
        subtitles.onchange = () => {
            select();
            if (!selected || selected.language) remember("subtitleLanguage", selected?.language || "");
        };
        const addNative = track => {
            if (!["captions", "subtitles"].includes(track.kind) || options.some(entry => entry.track === track)) return;
            track.mode = "disabled";
            append({ label: track.label || track.language || "Subtitles", language: track.language, track });
            if (track.language && track.language === preference("subtitleLanguage") && !selected) {
                subtitles.value = String(options.length);
                select();
            }
        };
        for (const track of current.textTracks) addNative(track);
        current.textTracks.addEventListener("addtrack", e => addNative(e.track), { signal });
        if (/\.mkv$/i.test(copy.name) || (copy.plex && /\.mkv$/i.test(new URL(copy.url).pathname))) {
            matroska(copy, signal).then(entries => {
                if (signal.aborted) return;
                for (const entry of entries) {
                    entry.track = current.addTextTrack("subtitles", entry.label, entry.language);
                    entry.track.mode = "disabled";
                    append(entry);
                    if (entry.language && entry.language === preference("subtitleLanguage") && !selected) {
                        subtitles.value = String(options.length);
                        select();
                    }
                }
            }).catch(() => { /* External and native tracks remain available. */ });
        }
        el("addSubtitle").onclick = () => el("subtitleFile").click();
        el("subtitleFile").onchange = async event => {
            const file = event.target.files[0];
            event.target.value = "";
            if (!file) return;
            try {
                if (file.size > 8 * 1024 * 1024) throw Error();
                const text = await file.text();
                if (signal.aborted) return;
                const track = current.addTextTrack("subtitles", file.name);
                track.mode = "hidden";
                for (const cue of externalCues(text, /\.(ass|ssa)$/i.test(file.name))) addCue(track, cue);
                if (!track.cues.length) throw Error();
                append({ label: file.name, track });
                subtitles.value = String(options.length);
                select();
            } catch {
                if (!signal.aborted) el("notice").textContent = "Choose an SRT, VTT, ASS or SSA subtitle file up to 8 MB.";
            }
        };
    }
    return {
        open, close,
        audio(entries, initial, choose) {
            if (!video) return;
            defaultAudio = initial;
            audio.replaceChildren(...entries.map((entry, index) =>
                new Option(entry.label || "Track " + (index + 1), String(index))));
            const language = preference("audioLanguage");
            const preferred = entries.findIndex(entry => language && entry.language === language);
            audio.selectedIndex = preferred >= 0 ? preferred : initial;
            audio.disabled = entries.length < 2;
            audio.onchange = () => {
                remember("audioLanguage", entries[audio.selectedIndex].language || "");
                choose(audio.selectedIndex);
            };
            choose(audio.selectedIndex);
        },
        resetAudio() { audio.selectedIndex = defaultAudio; },
    };
}
