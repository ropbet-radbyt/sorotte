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

export function castPanel(root, send, dismiss, minimize) {
    let state = {}, generation = 0, stream, peer, busy = false, closed = false;
    let lastReply = performance.now(), previous, previousViewers;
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
    const hint = node("p", "Room playback stays paused. Resuming playback or changing the shared playlist ends the cast.");
    hint.className = "cast-hint";
    const warning = node("p");
    warning.setAttribute("role", "alert");
    const video = node("video");
    video.playsInline = true;
    video.autoplay = true;
    video.hidden = true;
    const actions = node("div"), viewers = node("div");
    root.classList.add("cast-panel");
    const close = button("Close", dismiss);
    const back = button("Back to room", minimize);
    root.replaceChildren(heading, status, warning, video, actions, viewers, hint, back, close);

    function reset() {
        generation++;
        busy = false;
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
    async function pick() {
        const token = generation;
        busy = true;
        warning.textContent = "";
        render();
        try {
            const selection = await navigator.mediaDevices.getDisplayMedia({
                video: { displaySurface: "window", width: { max: 1280 }, height: { max: 720 }, frameRate: { max: 30 } },
                audio: { echoCancellation: false, autoGainControl: false, noiseSuppression: false },
                windowAudio: "window", systemAudio: "exclude", monitorTypeSurfaces: "exclude", selfBrowserSurface: "exclude"
            });
            if (token !== generation) return stop(selection);
            stream = selection;
            const surface = stream.getVideoTracks()[0]?.getSettings().displaySurface;
            if (!["window", "browser"].includes(surface)) throw Error("Choose a window or tab.");
            stream.getVideoTracks()[0].onended = () => {
                if (token === generation) leave("Capture ended.");
            };
            video.muted = true;
            video.controls = false;
            video.srcObject = stream;
            video.hidden = false;
            await video.play();
            if (token !== generation) return;
            busy = false;
            render();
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
        back.hidden = !minimize || !state.role;
        close.hidden = !!state.role && !!minimize;
        root.dataset.role = state.role || "";
        root.dataset.live = peer?.connectionState === "connected" ? "yes" : "no";
        // ICE state can change between pressing and releasing Allow. Keep
        // the actual controls mounted until the ticket list changes.
        const tickets = JSON.stringify([state.id, state.viewers]);
        if (tickets !== previousViewers) {
            previousViewers = tickets;
            viewers.replaceChildren();
            const id = state.id;
            for (const viewer of state.viewers || []) {
                const row = node("div");
                row.className = "cast-viewer";
                row.append(node("span", viewer.name), node("small", viewer.approved ? "Approved" : "Wants to watch"));
                const decide = allow => send({ op: "decide", id, ticket: viewer.ticket, allow });
                if (!viewer.approved) row.append(button("Allow", () => decide(true)));
                row.append(button(viewer.approved ? "Remove" : "Decline", () => decide(false)));
                viewers.append(row);
            }
        }
        if (!state.room) status.textContent = "Checking room…";
        else if (state.role === "presenter") {
            status.textContent = peer?.connectionState === "connected" ? `Sharing · ${state.viewers?.filter(v => v.approved).length || 0} approved · ${state.viewers?.filter(v => !v.approved).length || 0} waiting` : "Connecting…";
            actions.append(button("Stop sharing", () => leave()));
        } else if (state.role) {
            status.textContent = state.role === "waiting" ? "Waiting for " + state.presenter + " to approve…" :
                (peer?.connectionState === "connected" ? "Watching " + state.presenter : "Connecting…");
            actions.append(button(state.role === "waiting" ? "Cancel request" : "Leave cast", () => leave()));
        } else if (state.id) {
            status.textContent = state.presenter + " is sharing.";
            actions.append(button("Ask to watch", () => send({ op: "watch", id: state.id })));
        } else if (!state.paused) status.textContent = "Pause room playback before sharing.";
        else if (!state.canPresent) status.textContent = "Only controllers can share in this room.";
        else if (busy) status.textContent = stream ? "Connecting…" : "Choose a window in the picker.";
        else if (stream) {
            status.textContent = stream.getAudioTracks().length ?
                "Private preview with sound. Other windows of the same app may be heard." : "Private preview · Video only.";
            actions.append(button("Start sharing", connect), button("Cancel", () => leave()));
        } else if (navigator.mediaDevices?.getDisplayMedia) {
            status.textContent = "Keep the window visible. Sharing audio may include other windows of that app. You can preview before sharing.";
            actions.append(button("Choose window", pick));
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
            if (lost || ((stream || busy) && !next.role && (next.id || !next.paused || !next.canPresent)) ||
                (error && busy) || (state.room && next.room !== state.room)) reset();
            if (lost) warning.textContent = "Sharing ended or access was withdrawn.";
            if (error) warning.textContent = error;
            state = next;
            if (error && state.role === "approved") return leave(error);
            // A new panel must never inherit a previous panel's media session.
            if (!peer && ["presenter", "viewer"].includes(state.role)) return leave();
            if (state.role === "approved" && !peer && !error) connect();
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
