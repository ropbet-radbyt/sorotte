import { castPanel } from "./cast.js";

const host = window.chrome.webview;
const root = document.querySelector("main");
const post = message => host.postMessage(message);
let pixels, reader, attached = false, waiting = false, displayed = false;
const panel = castPanel(root, request => post(JSON.stringify(request)), closePanel, () => post("hide"));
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
let pending = "";
host.addEventListener("message", event => {
    const message = JSON.parse(event.data);
    if (message.mpvVolume !== undefined) {
        waiting = false;
        if (root.dataset.role === "viewer") video.volume = message.mpvVolume;
        if (!displayed && !pending) post("hide");
        displayed = true;
        return;
    }
    const tickets = (message.viewers || []).filter(v => !v.approved).map(v => v.ticket).join(",");
    if (attached && tickets && pending !== tickets) post("show");
    if (displayed && pending && !tickets && message.role === "presenter") post("hide");
    pending = tickets;
    panel.receive(message);
});
