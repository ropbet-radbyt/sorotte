const videoCodecs = { H264: "H.264", H265: "H.265", AV1: "AV1" };

function videoFormats(formats, codec) {
    return formats.filter(c => {
        if (c.mimeType.toUpperCase() !== "VIDEO/" + codec) return false;
        const params = new URLSearchParams((c.sdpFmtpLine || "").replaceAll(";", "&"));
        // Use a single interoperable profile on both encoders.
        if (codec === "H264") return params.get("packetization-mode") === "1";
        if (codec === "H265") return (params.get("profile-id") || "1") === "1";
        return codec === "AV1" && (params.get("profile") || "0") === "0";
    });
}

// Both endpoints offer to the room's relay. No external ICE services.
async function offer(pc, stream, height, fps, codec) {
    const full = height === 1080;
    const maxBitrate = full ? (fps === 60 ? 10000000 : 6500000) : (fps === 60 ? 6000000 : 3800000);
    // Share one captured track between two encoders. With H.264 simulcast
    // the low layer can overshoot its budget when the high layer is busy.
    const kinds = stream ? ["video", "audio", "video"] : ["video", "audio"];
    for (const [mid, kind] of kinds.entries()) {
        const video = kind === "video";
        const options = { direction: stream ? "sendonly" : "recvonly" };
        if (stream && video) options.sendEncodings = [mid === 2
            ? { scaleResolutionDownBy: full ? 3 : 2, maxFramerate: fps, maxBitrate: fps === 60 ? 720000 : 490000 }
            : { scaleResolutionDownBy: 1, maxFramerate: fps, maxBitrate }];
        const api = stream ? RTCRtpSender : RTCRtpReceiver;
        const supported = api.getCapabilities(kind).codecs;
        const codecs = video ? videoFormats(supported, codec) :
            supported.filter(c => c.mimeType === "audio/opus" || (!stream && c.mimeType === "audio/red"));
        if (video) {
            if (!codecs.length) throw Error((globalThis.chrome?.webview ? "Desktop casting in this WebView2 runtime" : "This browser") +
                " cannot " + (stream ? "send " : "play ") +
                (videoCodecs[codec] || "this codec") + ". " +
                (stream ? "Choose another codec." : "Try another browser or ask the presenter to use H.264."));
            codecs.push(...supported.filter(c => c.mimeType === "video/rtx"));
        } else if (!codecs.some(c => c.mimeType === "audio/opus")) {
            throw Error("This browser needs Opus audio support to cast.");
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

// Sample only while the user has Playback stats open. Never render candidate
// addresses, SDP, source names or participant identifiers.
function mediaStats(report, previous, publishing) {
    const rows = [...report.values()];
    const transport = rows.find(r => r.type === "transport" && r.selectedCandidatePairId);
    const pair = report.get(transport?.selectedCandidatePairId);
    const protocol = report.get(pair?.remoteCandidateId)?.protocol?.toUpperCase();
    const out = [];
    const ms = n => Number.isFinite(n) ? Math.round(n * 1000) + " ms" : "—";
    const tracks = rows.filter(r => r.type === (publishing ? "outbound-rtp" : "inbound-rtp"));
    let loss = 0, measured = false;
    for (const r of tracks) {
        const codec = report.get(r.codecId)?.mimeType?.split("/")[1];
        const before = previous?.get(r.id);
        const delta = key => before && r.timestamp > before.timestamp ?
            (r[key] - before[key]) * 1000 / (r.timestamp - before.timestamp) : NaN;
        const kbps = delta(publishing ? "bytesSent" : "bytesReceived") * .008;
        const bitrate = Number.isFinite(kbps) ? Math.round(kbps) + " kbps" : "…";
        const remote = publishing ? report.get(r.remoteId) : r;
        if (Number.isFinite(remote?.packetsLost)) {
            loss += remote.packetsLost;
            measured = true;
        }
        if (r.kind === "video" && r.frameWidth) {
            const fps = delta(publishing ? "framesEncoded" : "framesDecoded");
            const rate = Number.isFinite(fps) ? fps.toFixed(1) : r.framesPerSecond ?? "…";
            const label = publishing && r.mid === "2" ? "Low" : "Video";
            out.push(label + "   " + r.frameWidth + " × " + r.frameHeight + "   " + rate + " fps");
            out.push((codec || "Video") + "   " + bitrate + "   Jitter " + ms(remote?.jitter));
        } else if (r.kind === "audio" && (r.bytesReceived || r.bytesSent)) {
            out.push("Audio   " + (codec || "—") + "   " + bitrate + "   Jitter " + ms(remote?.jitter));
        }
    }
    out.push("Relay   " + (protocol || "Connecting") + "   RTT " + ms(pair?.currentRoundTripTime));
    const main = tracks.find(r => r.kind === "video" && r.mid !== "2");
    const extra = publishing ? "Encoder limit " + (main?.qualityLimitationReason ?? "—") :
        "Decoder drops " + (main?.framesDropped ?? "—");
    out.push("Lost packets " + (measured ? loss : "—") + "   " + extra);
    return out;
}

export function castPanel(root, send, dismiss, { watchId, windowAudio, onPlayback, defaults, onWatchError } = {}) {
    let state = {}, generation = 0, stream, peer, busy = false, closed = false;
    let captureTimer, audioSource;
    let previousStats;
    let connectingAt, disconnectedAt, connectedAt;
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
    function choice(name, values, suffix, initial) {
        const label = node("label", name + " ");
        const select = node("select");
        for (const value of values) select.add(new Option(value + suffix, value));
        select.value = String(initial ?? values[0]);
        if (!select.value) select.selectedIndex = 0;
        label.append(select);
        return select;
    }
    const resolution = choice("Resolution", [720, 1080], "p", defaults?.resolution);
    const rate = choice("Frame rate", [30, 60], " fps", defaults?.fps);
    const format = choice("Codec", Object.values(videoCodecs), "", defaults?.codec);
    const audio = node("input");
    audio.type = "checkbox";
    audio.checked = defaults?.appAudio !== false;
    const audioLabel = node("label");
    audioLabel.append(audio, windowAudio ? " Share application audio" : " Share audio when available");
    const selectedCodec = () => format.value.replace(".", "");
    const quality = node("div");
    quality.className = "cast-quality";
    quality.append(resolution.parentElement, rate.parentElement, format.parentElement);
    const compatibility = node("p", "");
    compatibility.className = "cast-hint";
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
    const stage = root.closest("#stage") || root;
    video.onresize = () => {
        if (video.videoHeight) stage.style.setProperty("--cast-ratio", video.videoWidth / video.videoHeight);
    };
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
        previousStats = connectingAt = disconnectedAt = connectedAt = undefined;
        stage.style.removeProperty("--cast-ratio");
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
        if (onWatchError && message) return onWatchError(message);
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
                video: { displaySurface: tab ? "browser" : "window", width: { max: Number(resolution.value) * 16 / 9 },
                    height: { max: Number(resolution.value) }, frameRate: { ideal: Number(rate.value), max: Number(rate.value) } },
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
            if (rate.value === "60") stream.getVideoTracks()[0].contentHint = "motion";
            const surface = stream.getVideoTracks()[0]?.getSettings().displaySurface;
            if (!["window", "browser"].includes(surface)) throw Error("Choose a window or tab.");
            stream.getVideoTracks()[0].onended = () => {
                if (token === generation) dismiss();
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
    function connectionError() {
        const answer = peer?.remoteDescription?.sdp;
        if (!answer) return "The server did not answer the cast request. Reconnect to the room and try again.";
        const tcp = /^a=candidate:\S+ \d+ tcp /im.test(answer);
        const port = answer.match(/^a=candidate:\S+ \d+ \w+ \d+ \S+ (\d+) /im)?.[1];
        const endpoint = (tcp ? "UDP or TCP" : "UDP") + (port ? " port " + port : "");
        return "Cannot reach the cast relay on " + endpoint + ". " +
            (tcp ? "Check your VPN extension or firewall, or try another browser." :
                "This server has no TCP fallback. Try a browser or network that allows WebRTC over UDP.");
    }
    async function connect() {
        const token = generation;
        busy = true;
        warning.textContent = "";
        render();
        try {
            const pc = new RTCPeerConnection({ iceServers: [], bundlePolicy: "max-bundle" });
            peer = pc;
            connectingAt = performance.now();
            pc.onconnectionstatechange = () => {
                if (peer !== pc) return;
                if (pc.connectionState === "failed") return leave(connectionError());
                if (pc.connectionState === "connected") {
                    connectedAt = performance.now();
                    connectingAt = disconnectedAt = undefined;
                }
                if (pc.connectionState === "disconnected") disconnectedAt ??= performance.now();
                render();
            };
            if (!stream) {
                const received = new MediaStream();
                video.controls = !onPlayback;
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
                    if (e.track.kind === "audio") onPlayback?.(video, state.role);
                    video.hidden = false;
                    video.play().catch(() => {
                        if (peer === pc && video.paused) warning.textContent = "Press play to watch with sound.";
                    });
                };
            }
            const codec = stream ? selectedCodec() : state.codec || "H264";
            const sdp = await offer(pc, stream, Number(resolution.value), Number(rate.value), codec);
            if (generation !== token) return;
            const request = stream ? { op: "start", room: state.room, offer: sdp } : { op: "join", id: state.id, offer: sdp };
            if (state.fullHd && (!stream || resolution.value === "1080")) request.fullHd = true;
            if (codec !== "H264") request.codec = codec;
            send(request);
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
        const live = peer?.connectionState === "connected" ? "yes" : "no";
        if (root.dataset.live !== live) root.dataset.live = live;
        onPlayback?.(state.role ? video : null, state.role);
        if (!state.room && warning.textContent) status.textContent = "";
        else if (!state.room) status.textContent = "Checking room…";
        else if (state.role) {
            const sharing = state.role === "presenter";
            status.textContent = peer?.connectionState === "connected" ?
                (sharing ? "Sharing with the room" : "Watching " + state.presenter) : disconnectedAt !== undefined ? "Reconnecting…" : "Connecting…";
            actions.append(button(sharing ? "Stop sharing" : "Leave cast", dismiss));
        } else if (busy) {
            status.textContent = peer ? "Connecting…" : stream ? "Starting capture…" : "Choose a window in the picker.";
        } else if (state.id) {
            status.textContent = state.presenter + " is sharing.";
            actions.append(button("Watch", connect));
        } else if (!state.canPresent) status.textContent = "Only controllers can share in this room.";
        else if (navigator.mediaDevices?.getDisplayMedia) {
            status.textContent = "Selecting a source starts sharing immediately with everyone in this room. Application audio may include other windows of the same app.";
            resolution.options[1].disabled = !state.fullHd;
            if (!state.fullHd) resolution.value = "720";
            const formats = globalThis.RTCRtpSender?.getCapabilities?.("video")?.codecs || [];
            for (const option of format.options) {
                const codec = option.value.replace(".", "");
                const available = (state.videoCodecs || ["H264"]).includes(codec) &&
                    videoFormats(formats, codec).length > 0;
                option.disabled = !available;
                option.textContent = option.value + (available ? "" : " (unavailable)");
            }
            if (format.selectedOptions[0]?.disabled) {
                const supported = [...format.options].find(o => !o.disabled);
                if (!supported) {
                    status.textContent = "No compatible video encoder. Try another browser with WebRTC video support.";
                    return;
                }
                format.value = supported.value;
            }
            const preferred = [...format.options].find(o => o.value === defaults?.codec);
            const fallback = [];
            if (preferred?.disabled) fallback.push(preferred.value);
            if (Number(defaults?.resolution) === 1080 && !state.fullHd) fallback.push("1080p");
            compatibility.textContent = (fallback.length ? fallback.join(" and ") +
                " unavailable here. Check the settings above before sharing. " : "") +
                "Every viewer needs the selected codec. H.264 works on the most devices.";
            actions.append(quality, compatibility, audioLabel);
            audioLabel.style.display = "block";
            audioLabel.style.marginBottom = "12px";
            if (windowAudio) {
                const label = () => audio.checked ? "Window with app audio" : "Choose without audio";
                const choose = button(label(), () => pick(audio.checked));
                audio.onchange = () => { choose.textContent = label(); };
                actions.append(choose);
            } else {
                actions.append(button("Choose tab", () => pick(audio.checked, true)),
                    button("Choose window", () => pick(audio.checked)),
                    button("Choose without audio", () => pick(false)));
            }
        } else status.textContent = "Waiting for a presenter. This browser cannot share windows.";
    }
    const timer = setInterval(() => {
        const now = performance.now();
        if (now - lastReply > 10000) {
            if (state.room || peer || busy || !warning.textContent) {
                watchId = null;
                leave("The room stopped responding. Reconnect to the room and try again.");
            } else send({ op: "poll" });
            return;
        }
        // Give ICE both paths, but explain failure before the relay expires
        // the pending participant (15 s). Some browsers stay in "new" forever.
        if ((connectingAt !== undefined && now - connectingAt > 11000) ||
            (disconnectedAt !== undefined && now - disconnectedAt > 6000)) return leave(connectionError());
        if (!stream && connectedAt !== undefined && now - connectedAt > 10000 && !video.videoWidth) {
            return leave("Connected to the relay, but no video arrived. Ask the presenter to check the shared window and restart sharing.");
        }
        send({ op: "poll" });
    }, 1000);
    send({ op: "poll" });
    return {
        async stats() {
            const pc = peer;
            if (!pc) return [];
            const report = await pc.getStats();
            if (peer !== pc) return [];
            const lines = mediaStats(report, previousStats, !!stream);
            previousStats = report;
            return lines;
        },
        receive({ answer, error, ...next }) {
            if (closed) return;
            lastReply = performance.now();
            const lost = state.role && (next.id !== state.id || !next.role);
            if (lost && !error) {
                if (next.id === state.id && peer) return leave(connectionError());
                return dismiss();
            }
            if (lost || (busy && !next.role && (stream || !peer) && (next.id || !next.canPresent)) ||
                (error && busy) || (state.room && next.room !== state.room)) reset();
            if (error && onWatchError) return onWatchError(error);
            if (error) warning.textContent = error;
            state = next;
            if (!peer && state.role) return leave(warning.textContent);
            if (watchId) {
                const expected = watchId;
                watchId = null;
                if (state.id === expected && !error) return connect();
                if (onWatchError) return onWatchError("That cast has ended.");
                warning.textContent = "That cast has ended.";
            }
            if (answer && peer) {
                const pc = peer;
                busy = false;
                pc.setRemoteDescription({ type: "answer", sdp: answer }).catch(() => {
                    if (peer === pc) leave("Media negotiation failed. Try H.264 or a browser that supports the selected codec and Opus.");
                });
            }
            render();
        },
        close() {
            closed = true;
            clearInterval(timer);
            if (state.role) send({ op: "leave", id: state.id });
            reset();
            onPlayback?.(null);
            delete root.dataset.role;
            delete root.dataset.live;
            root.replaceChildren();
        }
    };
}
