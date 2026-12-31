// Both endpoints offer to the room's relay. No external ICE services.
async function offer(pc, stream) {
    // Share one captured track between two encoders. With H.264 simulcast
    // the low layer can overshoot its budget when the high layer is busy.
    const kinds = stream ? ["video", "audio", "video"] : ["video", "audio"];
    for (const [mid, kind] of kinds.entries()) {
        const video = kind === "video";
        const options = { direction: stream ? "sendonly" : "recvonly" };
        if (stream && video) options.sendEncodings = [mid === 2
            ? { scaleResolutionDownBy: 2, maxBitrate: 490000 }
            : { scaleResolutionDownBy: 1, maxBitrate: 3800000 }];
        const codecs = RTCRtpSender.getCapabilities(kind).codecs.filter(c => video ?
            (c.mimeType === "video/H264" && c.sdpFmtpLine?.includes("packetization-mode=1")) ||
            c.mimeType === "video/rtx" :
            c.mimeType === "audio/opus" || (!stream && c.mimeType === "audio/red"));
        if (!codecs.some(c => c.mimeType === (video ? "video/H264" : "audio/opus"))) {
            throw Error("H.264 and Opus are required.");
        }
        const track = stream?.getTracks().find(t => t.kind === kind);
        const transceiver = pc.addTransceiver(track || kind, options);
        transceiver.setCodecPreferences(codecs);
        if (stream && video) {
            // Let the relay choose resolution independently for each viewer.
            const params = transceiver.sender.getParameters();
            params.degradationPreference = "maintain-resolution";
            await transceiver.sender.setParameters(params);
        }
    }
    const description = await pc.createOffer();
    const pt = description.sdp.match(/a=rtpmap:(\d+) opus\/48000/i)?.[1];
    const line = description.sdp.split("\r\n").find(l => l.startsWith("a=fmtp:" + pt + " "));
    if (!line) throw Error("Missing Opus parameters.");
    description.sdp = description.sdp.replace(line, line + ";stereo=1;sprop-stereo=1;maxaveragebitrate=128000");
    await pc.setLocalDescription(description);
    return description.sdp;
}

function stop(stream) {
    stream?.getTracks().forEach(t => t.stop());
}

export function castPanel(root, send, dismiss, { watchId, windowAudio } = {}) {
    let state = {}, generation = 0, stream, peer, busy = false, closed = false;
    let captureTimer, audioSource;
    let lastReply = performance.now(), previous;
    function node(tag, text = "") {
        const n = document.createElement(tag);
        n.textContent = text;
        return n;
    }
    function button(label, action) {
        const b = node("button", label);
        b.type = "button";
        b.onclick = action;
        return b;
    }
    const heading = node("h2", "Room casting");
    const status = node("p", "Checking room…");
    status.setAttribute("role", "status");
    const hint = node("p", "Sharing pauses the playlist. Resuming playback or changing the playlist ends the cast.");
    hint.className = "cast-hint";
    const warning = node("p");
    warning.setAttribute("role", "alert");
    const video = node("video");
    video.playsInline = true;
    video.autoplay = true;
    video.hidden = true;
    const actions = node("div");
    root.classList.add("cast-panel");
    const close = button("Close", dismiss);
    root.replaceChildren(heading, status, warning, video, actions, hint, close);

    function reset() {
        generation++;
        clearTimeout(captureTimer);
        warning.textContent = "";
        busy = false;
        audioSource?.stop();
        audioSource = null;
        stop(stream);
        stream = null;
        peer?.close();
        peer = null;
        video.srcObject = null;
        video.hidden = true;
        previous = null;
    }
    function leave(message = "") {
        if (state.role) send({ op: "leave", id: state.id });
        reset();
        state = {};
        warning.textContent = message;
        render();
        send({ op: "poll" });
    }
    async function pick(withAudio, tab = false) {
        const browserAudio = withAudio && !windowAudio;
        const token = generation;
        busy = true;
        warning.textContent = "";
        render();
        try {
            // The browser does not distinguish a slow choice from a stuck
            // application-audio lookup. Keep the picker valid in either case.
            captureTimer = setTimeout(() => {
                warning.textContent = withAudio
                    ? "If the picker closed without a preview, close and reopen Cast. Try Choose without audio, or share a tab with audio in Sorotte web."
                    : "If the picker closed without a preview, close and reopen Cast and try another visible window.";
            }, 10000);
            const selection = await navigator.mediaDevices.getDisplayMedia({
                video: { displaySurface: tab ? "browser" : "window", width: { max: 1280 }, height: { max: 720 }, frameRate: { max: 30 } },
                audio: browserAudio ? { echoCancellation: false, autoGainControl: false, noiseSuppression: false } : false,
                windowAudio: browserAudio && !tab ? "window" : "exclude",
                systemAudio: "exclude", monitorTypeSurfaces: "exclude", selfBrowserSurface: "exclude"
            });
            if (token !== generation) return stop(selection);
            clearTimeout(captureTimer);
            warning.textContent = "";
            stream = selection;
            if (!browserAudio) {
                for (const track of stream.getAudioTracks()) {
                    track.stop();
                    stream.removeTrack(track);
                }
            }
            const surface = stream.getVideoTracks()[0]?.getSettings().displaySurface;
            if (!["window", "browser"].includes(surface)) throw Error("Choose a window or tab.");
            stream.getVideoTracks()[0].onended = () => {
                if (token === generation) leave("Capture ended.");
            };
            render();
            captureTimer = setTimeout(() => leave("Capture did not start. Keep the source visible or try without audio."), 10000);
            if (windowAudio && withAudio) {
                audioSource = windowAudio(stream.getVideoTracks()[0], () => {
                    if (token === generation) leave("Application audio failed. Try video only or share a tab in Sorotte web.");
                });
                const track = await audioSource.ready;
                if (token !== generation) return track?.stop();
                stream.addTrack(track);
            }
            video.muted = true;
            video.controls = false;
            video.srcObject = stream;
            video.hidden = false;
            await video.play();
            if (token !== generation) return;
            clearTimeout(captureTimer);
            await connect();
        } catch (e) {
            if (token === generation) leave(e.name === "NotAllowedError" ? "Capture cancelled or blocked." : e.message);
        }
    }
    async function connect() {
        const token = generation;
        busy = true;
        warning.textContent = "";
        render();
        try {
            const pc = new RTCPeerConnection({ iceServers: [], bundlePolicy: "max-bundle" });
            peer = pc;
            pc.onconnectionstatechange = () => {
                if (peer !== pc) return;
                if (pc.connectionState === "failed") leave("Media connection failed. Check UDP reachability.");
                else render();
            };
            if (!stream) {
                const received = new MediaStream();
                video.controls = true;
                video.muted = false;
                video.srcObject = received;
                pc.ontrack = e => {
                    if (peer !== pc) return;
                    // Keep enough audio queued to ride out a transient video
                    // backlog and let the next packet repair a lost Opus frame.
                    if (e.track.kind === "audio" && "jitterBufferTarget" in e.receiver) {
                        e.receiver.jitterBufferTarget = 120;
                    }
                    received.addTrack(e.track);
                    video.hidden = false;
                    video.play().catch(() => {
                        if (peer === pc && video.paused) warning.textContent = "Press play to watch with sound.";
                    });
                };
            }
            const sdp = await offer(pc, stream);
            if (generation !== token) return;
            send(stream ? { op: "start", room: state.room, offer: sdp } : { op: "join", id: state.id, offer: sdp });
        } catch (e) {
            if (generation === token) leave(e.message);
        }
    }
    function render() {
        // Preserve keyboard focus and playback across unchanged heartbeats.
        const key = JSON.stringify([state, busy, !!stream, peer?.connectionState]);
        if (key === previous) return;
        previous = key;
        heading.textContent = state.room ? "Cast · " + state.room : "Room casting";
        actions.replaceChildren();
        close.hidden = !!state.role;
        root.dataset.role = state.role || "";
        root.dataset.live = peer?.connectionState === "connected" ? "yes" : "no";
        if (!state.room) status.textContent = "Checking room…";
        else if (state.role) {
            const sharing = state.role === "presenter";
            status.textContent = peer?.connectionState === "connected" ?
                (sharing ? "Sharing with the room" : "Watching " + state.presenter) : "Connecting…";
            actions.append(button(sharing ? "Stop sharing" : "Leave cast", dismiss));
        } else if (busy) {
            status.textContent = peer ? "Connecting…" : stream ? "Starting capture…" : "Choose a window in the picker.";
        } else if (state.id) {
            status.textContent = state.presenter + " is sharing.";
            actions.append(button("Watch", connect));
        } else if (!state.canPresent) status.textContent = "Only controllers can share in this room.";
        else if (navigator.mediaDevices?.getDisplayMedia) {
            status.textContent = "Selecting a source starts sharing immediately with everyone in this room. Application audio may include other windows of the same app.";
            if (!windowAudio) actions.append(button("Choose tab", () => pick(true, true)));
            actions.append(button(windowAudio ? "Window with app audio" : "Choose window", () => pick(true)),
                button("Choose without audio", () => pick(false)));
        } else status.textContent = "Waiting for a presenter. This browser cannot share windows.";
    }
    const timer = setInterval(() => {
        if (performance.now() - lastReply > 10000) return dismiss();
        send({ op: "poll" });
    }, 1000);
    send({ op: "poll" });
    return {
        receive({ answer, error, ...next }) {
            if (closed) return;
            lastReply = performance.now();
            const lost = state.role && (next.id !== state.id || !next.role);
            if (lost && !error) return dismiss();
            if (lost || (busy && !next.role && (stream || !peer) && (next.id || !next.canPresent)) ||
                (error && busy) || (state.room && next.room !== state.room)) reset();
            if (error) warning.textContent = error;
            state = next;
            if (!peer && state.role) return leave();
            if (watchId) {
                const expected = watchId;
                watchId = null;
                if (state.id === expected && !error) return connect();
                warning.textContent = "That cast has ended.";
            }
            if (answer && peer) {
                const pc = peer;
                busy = false;
                pc.setRemoteDescription({ type: "answer", sdp: answer }).catch(() => {
                    if (peer === pc) leave("Media negotiation failed.");
                });
            }
            render();
        },
        close() {
            closed = true;
            clearInterval(timer);
            if (state.role) send({ op: "leave", id: state.id });
            reset();
            root.replaceChildren();
        }
    };
}
