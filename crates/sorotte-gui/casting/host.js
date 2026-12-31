import { castPanel } from "./cast.js";

const host = window.chrome.webview;
const root = document.querySelector("main");
const post = message => host.postMessage(message);
let pixels, reader, attached = false, waiting = false, displayed = false;
let audioMessage;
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
    { watchId: window.watchCastId, windowAudio });
const video = root.querySelector("video");

function closePanel() {
    reader?.cancel();
    panel.close();
    post("close");
}

// Only local frames go over the shared buffer. Keep one outstanding at
// most so that a busy player never builds a queue of stale video frames.
async function display(track) {
    try {
        reader = new MediaStreamTrackProcessor({ track, maxBufferSize: 1 }).readable.getReader();
        for (;;) {
            const { value: frame, done } = await reader.read();
            if (done) break;
            try {
                if (waiting) continue;
                const { width, height } = frame.visibleRect;
                if (width > 1280 || height > 720) throw Error("Unexpected frame size");
                await frame.copyTo(pixels, { format: "BGRA" });
                waiting = true;
                post("frame:" + width + ":" + height);
            } finally {
                frame.close();
            }
        }
    } catch {
        post("display-error");
    }
}

function update() {
    if (!pixels) return;
    if (attached && !root.dataset.role) return closePanel();
    if (root.dataset.live !== "yes" || attached) return;
    const track = video.srcObject?.getVideoTracks()[0];
    if (!track) return;
    attached = true;
    display(track);
}
host.addEventListener("sharedbufferreceived", event => {
    pixels = new Uint8Array(event.getBuffer());
    root.classList.add("attached");
    video.volume = 0;
    update();
});
new MutationObserver(update).observe(root, { attributes: true, attributeFilter: ["data-live", "data-role"] });
video.addEventListener("loadeddata", update);

host.addEventListener("message", event => {
    if (event.data.startsWith("audio:")) return audioMessage?.(event.data.slice(6));
    const message = JSON.parse(event.data);
    if (message.mpvVolume !== undefined) {
        waiting = false;
        if (root.dataset.role === "viewer") video.volume = message.mpvVolume;
        if (!displayed) post("hide");
        displayed = true;
        return;
    }
    panel.receive(message);
});
