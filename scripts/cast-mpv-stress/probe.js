// Injected only into a private test copy of host.js. Send counters over the
// local test adapter, never through the room server. Do not transmit SDP.
let stressPc, stressSubmitted = 0, stressLast = 0, stressHeight = 0;
let stressDraws = [], stressBusy = 0, stressBytes = 0;
window.RTCPeerConnection = class extends RTCPeerConnection {
    constructor(...args) {
        super(...args);
        window.receiver = stressPc = this;
    }
};
window.chrome.webview.addEventListener("message", async event => {
    if (event.data.startsWith("audio:")) return;
    const msg = JSON.parse(event.data);
    if (msg.mpvVolume !== undefined) {
        const now = performance.now();
        stressDraws.push([Math.round((now - stressSubmitted) * 10) / 10,
            stressLast ? Math.round(now - stressLast) : 0]);
        stressLast = now;
    }
    if (!msg.stress) return;
    event.stopImmediatePropagation();
    const probe = await sample("video");
    const encoders = {};
    if (stressPc && root.dataset.role === "presenter") {
        for (const r of (await stressPc.getStats()).values()) {
            if (r.type === "media-source" && r.kind === "video") probe.capture = r.frames;
            if (r.type === "outbound-rtp" && r.kind === "video")
                encoders[r.mid] = { frames: r.framesEncoded, height: r.frameHeight, bytes: r.bytesSent,
                    seconds: r.totalEncodeTime, limit: r.qualityLimitationReason };
        }
    }
    Object.assign(probe, { keepAspect: proportions.checked, playbackStats: stats.checked, paused: video.paused, encoders, draws: stressDraws, busy: stressBusy, bgra: stressBytes,
        submitted, drawHeight: stressHeight, browser: navigator.userAgent.match(/Edg\/[^ ]+/)?.[0] });
    stressDraws = [];
    post(JSON.stringify({ probe }));
});
