import { castPanel } from "./cast.js";

const host = window.chrome.webview;
const root = document.querySelector("main");
const post = message => host.postMessage(message);
let pixels, reader, attached = false, waiting = false, displayed = false;
let minimized = false, lastPoll = 0;
let audioMessage, pendingFrame, lastFrame = 0, submitted = 0, skipped = 0;
const stats = document.createElement("input");
stats.type = "checkbox";
stats.checked = !!window.castDefaults?.playbackStats;
let sampling = false, lastSample = 0, lastCount = 0;
async function sampleStats() {
    if (!stats.checked || !attached || sampling) return;
    sampling = true;
    try {
        const lines = await panel.stats();
        const now = performance.now();
        const rate = lastSample ? ((submitted - lastCount) * 1000 / (now - lastSample)).toFixed(1) : "…";
        lastSample = now;
        lastCount = submitted;
        lines.push("mpv   " + rate + " fps   Skipped " + skipped);
        if (stats.checked && attached) post("stats:" + lines.join("\n"));
    } catch {
        if (stats.checked) post("stats:Waiting for playback data…");
    } finally { sampling = false; }
}
stats.onchange = () => {
    lastSample = 0;
    if (!stats.checked) post("stats:");
    else sampleStats();
};
const proportions = document.createElement("input");
proportions.type = "checkbox";
proportions.checked = !!window.castDefaults?.keepAspect;
const fit = () => proportions.checked ? "keep" : "fill";
function windowAudio(track, failed) {
    // Chromium labels captured HWNDs as window:<decimal handle>:<id>.
    // Fail closed if this changes. Never guess by title or foreground window.
    const match = /^window:(-?[0-9]+):[0-9]+$/.exec(track.label);
    if (!match) throw Error("Cannot identify this window for audio. Try video only or a browser tab.");
    const ctx = new AudioContext({ sampleRate: 48000 });
    let closed = false;
    const ready = (async () => {
        await ctx.audioWorklet.addModule("./audio.js");
        await ctx.resume();
        if (closed) return;
        const input = new AudioWorkletNode(ctx, "window-audio", { numberOfInputs: 0, outputChannelCount: [2] });
        const output = ctx.createMediaStreamDestination();
        input.connect(output);
        return new Promise(resolve => {
            audioMessage = chunk => {
                if (chunk === "error") return failed();
                if (chunk === "ready") return resolve(output.stream.getAudioTracks()[0]);
                const data = Uint8Array.from(atob(chunk), c => c.charCodeAt(0));
                input.port.postMessage(new Int16Array(data.buffer), [data.buffer]);
            };
            post("audio:" + match[1]);
        });
    })();
    return { ready, stop() {
        closed = true;
        audioMessage = null;
        post("audio:stop");
        ctx.close();
    } };
}
const panel = castPanel(root, request => post(JSON.stringify(request)), closePanel,
    { defaults: window.castDefaults, onWatchError: window.watchCastId ?
        message => post("connection-error:" + message) : undefined,
        watchId: window.watchCastId, windowAudio });
const video = root.querySelector("video");

function closePanel() {
    attached = false;
    pendingFrame?.close();
    pendingFrame = null;
    reader?.cancel();
    panel.close();
    post("close");
}

// One shared-buffer write at a time. Keep only the newest frame to present
// immediately on acknowledgement, without waiting another capture interval.
async function submit(frame) {
    waiting = true;
    try {
        const { width, height } = frame.visibleRect;
        if (width > 1920 || height > 1080) throw Error("Unexpected frame size");
        await frame.copyTo(pixels, { format: "BGRA" });
        submitted++;
        lastFrame = performance.now();
        post("frame:" + width + ":" + height + ":" + fit());
    } catch {
        post("display-error");
    } finally {
        frame.close();
    }
}
function redraw() {
    lastPoll = performance.now();
    waiting = true;
    post("redraw:" + fit());
}
async function display(track) {
    try {
        reader = new MediaStreamTrackProcessor({ track, maxBufferSize: 1 }).readable.getReader();
        for (;;) {
            const { value: frame, done } = await reader.read();
            if (done) break;
            // Keep the newest frame for restore, including a static final frame.
            // Only the local overlay sleeps. WebRTC and audio keep running.
            if (waiting || minimized) {
                if (pendingFrame) {
                    pendingFrame.close();
                    if (!minimized) skipped++;
                }
                pendingFrame = frame;
                if (minimized && !waiting && performance.now() - lastPoll >= 210) redraw();
            } else await submit(frame);
        }
    } catch {
        post("display-error");
    }
}

function update() {
    if (!pixels) return;
    if (attached && !root.dataset.role) {
        const error = root.querySelector("[role=alert]")?.textContent;
        if (error) return post("connection-error:" + error);
        return closePanel();
    }
    if (root.dataset.live !== "yes" || attached) return;
    const track = video.srcObject?.getVideoTracks()[0];
    if (!track) return;
    attached = true;
    display(track);
}
host.addEventListener("sharedbufferreceived", event => {
    pixels = new Uint8Array(event.getBuffer());
    root.classList.add("attached");
    const label = document.createElement("label");
    label.append(proportions, " Keep original proportions in mpv");
    const diagnostics = document.createElement("label");
    diagnostics.append(stats, " Playback stats (Ctrl+I in mpv)");
    root.append(label, diagnostics);
    setInterval(sampleStats, 1000);
    setInterval(() => {
        if (displayed && !waiting && performance.now() - lastFrame >= 200) {
            if (performance.now() - lastPoll >= 200) redraw();
        }
    }, 250);
    video.volume = 0;
    update();
});
new MutationObserver(update).observe(root, { attributes: true, attributeFilter: ["data-live", "data-role"] });
video.addEventListener("loadeddata", update);

host.addEventListener("message", event => {
    if (event.data.startsWith("audio:")) return audioMessage?.(event.data.slice(6));
    const message = JSON.parse(event.data);
    if (message.mpvVolume !== undefined) {
        if (message.toggleStats) stats.click();
        waiting = false;
        minimized = !!message.minimized;
        if (pendingFrame && !minimized) {
            const frame = pendingFrame;
            pendingFrame = null;
            submit(frame);
        }
        if (root.dataset.role === "viewer") video.volume = message.mpvVolume;
        if (!displayed) post("hide");
        displayed = true;
        return;
    }
    panel.receive(message);
});
