// Exercise the live room in the installed browser without a browser driver.
// Only the disposable local test gateway receives requests. No changes to
// the app, the YouTube origin or the user's normal browser profile.
const http = require("node:http");
const net = require("node:net");
const { once } = require("node:events");
const fs = require("node:fs");
const path = require("node:path");

async function observe() {
    const core = await (await import("/core.js")).loadCore();
    let target, seeks = 0, doSeek = 0;
    // Observe the isolated player's own timestamp as it arrives, separate
    // from the rounded seek slider. Never inspect the third-party frame.
    let embed;
    window.MessageChannel = class extends MessageChannel {
        constructor() {
            super();
            this.port1.addEventListener("message", ({ data }) => {
                if (data?.type !== "sample" || !Number.isFinite(data.time)) return;
                const at = performance.now();
                embed = { raw: data.time, rawRoom: core.room_position(at / 1000), rawState: data.state, at };
            });
        }
    };
    const post = MessagePort.prototype.postMessage;
    MessagePort.prototype.postMessage = function(...args) {
        if (args[0]?.command === "seek") {
            seeks++;
            target = args[0].value;
        }
        return post.apply(this, args);
    };
    const el = name => document.getElementById(name);
    let loads = 0, last, started = false, jumped = false;
    let room;
    // Only sample the public room clock received by the top-level client.
    window.WebSocket = class extends WebSocket {
        constructor(...args) {
            super(...args);
            this.addEventListener("message", event => {
                const state = JSON.parse(event.data).State?.playstate;
                if (Number.isFinite(state?.position)) room = state.position;
                if (state?.doSeek) doSeek++;
            });
        }
    };
    el("name").value = "StockGuest";
    el("connect").click();
    setInterval(async () => {
        const frame = el("youtubePlayer");
        if (frame && last !== frame) { loads++; last = frame; }
        const response = await fetch("/sample", { method: "POST", body: JSON.stringify({
            desktop: el("people").textContent.includes("Desktop"),
            ready: !!frame && !el("toggle").disabled,
            time: Number(el("position").value),
            raw: embed?.raw, rawRoom: embed?.rawRoom, rawState: embed?.rawState,
            rawAge: embed && Math.round(performance.now() - embed.at),
            state: el("status").textContent, loads, room, target, seeks, doSeek,
            projected: core.room_position(performance.now() / 1000),
            hidden: document.hidden,
            blocked: !el("resume").hidden,
            failed: !el("retryYoutube").hidden && !el("empty").hidden,
        }) });
        const action = await response.text();
        if (action === "play" && !started) {
            started = true;
            el("mute").click();
            el("toggle").click();
        } else if (action === "seek" && !jumped) {
            jumped = true;
            el("position").value = "120";
            el("position").dispatchEvent(new Event("change"));
        }
    }, 100);
}

async function check({ port, start, bin, tcp, attachDesktop, until, output, profile }) {
    const backend = await port();
    let sample = {}, action = "", readTime;
    const server = http.createServer((req, res) => {
        const host = req.headers.host;
        if (host !== main && host !== player) return res.writeHead(403).end();
        if (req.method === "POST" && req.url === "/sample" && req.headers.origin === origin) {
            let data = "";
            req.on("data", chunk => { if (data.length < 512) data += chunk; });
            req.on("end", () => {
                try { sample = { ...JSON.parse(data), at: performance.now() }; }
                catch { return res.writeHead(400).end(); }
                // Pair this browser sample immediately. Waiting for the next
                // test poll can put the desktop reading a full tick ahead.
                sample.paired = readTime?.();
                res.end(action);
            });
            return;
        }
        if (req.method !== "GET" || !req.url.startsWith("/")) return res.writeHead(404).end();
        if (host === main && req.url === "/observe.js") {
            res.setHeader("Content-Type", "text/javascript");
            return res.end('import "/bootstrap.js"; (' + observe.toString() + ')();');
        }
        // Keep both original host names, CSP and WebSocket origin checks.
        // The test module imports the original app before touching its controls.
        const dest = http.get({ host: "127.0.0.1", port: backend, path: req.url, headers: { host } }, response => {
            if (host !== main || req.url !== "/") {
                res.writeHead(response.statusCode, response.headers);
                return response.pipe(res);
            }
            let html = "";
            response.on("data", chunk => { html += chunk; });
            response.on("end", () => {
                const headers = { ...response.headers };
                delete headers["content-length"];
                res.writeHead(response.statusCode, headers);
                res.end(html.replace('src="/bootstrap.js"', 'src="/observe.js"'));
            });
        });
        dest.on("error", () => res.writeHead(502).end());
    });
    server.on("upgrade", (req, socket, head) => {
        if (req.headers.host !== main || req.headers.origin !== origin || req.url !== "/session") return socket.destroy();
        const upstream = net.connect(backend, "127.0.0.1");
        socket.on("error", () => upstream.destroy());
        upstream.on("error", () => socket.destroy());
        socket.on("close", () => upstream.destroy());
        upstream.write("GET /session HTTP/1.1\r\n" + Object.entries(req.headers)
            .map(([k, v]) => k + ": " + v).join("\r\n") + "\r\n\r\n");
        upstream.write(head);
        socket.pipe(upstream).pipe(socket);
    });
    server.listen(0, "127.0.0.1");
    await once(server, "listening");
    const main = "127.0.0.1:" + server.address().port;
    const player = "sorotte-player.localhost:" + server.address().port;
    const origin = "http://" + main;
    const results = [];
    try {
        const web = start(bin("sorotte-web"), [], {
            SOROTTE_WEB_LISTEN: "127.0.0.1:" + backend, SOROTTE_WEB_SERVER: "127.0.0.1:" + tcp,
            SOROTTE_WEB_ORIGIN: origin,
        });
        await until("stock browser gateway", () => web.output?.includes("Sorotte Web at"));
        // Windows can mark the disposable test window hidden behind another
        // window. Keep the page active without changing autoplay policy.
        start(process.env.BRAVE, ["--no-first-run", "--no-default-browser-check", "--mute-audio",
            "--disable-backgrounding-occluded-windows", "--disable-features=CalculateNativeWinOcclusion",
            "--window-size=1280,940", "--user-data-dir=" + profile, origin + "/#room=Screening&server=local"]);
        await until("stock browser", () => sample.at, 15000);
        const { command, desktop } = await attachDesktop();
        readTime = async () => {
            const mpv = await command("get_property", "time-pos").catch(() => null);
            return { mpv, received: performance.now() };
        };
        await until("desktop participant", () => sample.desktop);
        desktop.stdin.write("qas https://youtu.be/aqz-KE-bpKQ\n");
        await until("both players ready", async () => sample.ready &&
            await command("get_property", "duration").catch(() => 0) > 330 &&
            await command("get_property", "seeking").catch(() => true) === false, 30000);
        // Change only this disposable player's current file for a cache
        // comparison. Leave the normal case on the desktop defaults.
        if (process.env.WEB_QA_READ_AHEAD) {
            const seconds = Number(process.env.WEB_QA_READ_AHEAD);
            if (!Number.isFinite(seconds) || seconds < 5 || seconds > 600) throw Error("Invalid QA read-ahead");
            await command("set_property", "file-local-options/cache-secs", seconds);
            if (Number(await command("get_property", "options/cache-secs")) !== seconds) {
                throw Error("Read-ahead not applied");
            }
        }
        console.log("Read-ahead (seconds)", await command("get_property", "options/cache-secs"));
        async function compare(label, target, duration) {
            let baseline;
            const startTime = performance.now();
            await until(label, async () => {
                if (sample.blocked) throw Error(sample.hidden ? "Test window hidden during playback" : "Browser blocked autoplay");
                if (sample.failed) throw Error("Embedded player failed");
                const { time, state, loads, at, room, projected, doSeek, seeks, target: dispatched } = sample;
                const { raw, rawRoom, rawState, rawAge, paired } = sample;
                if (!paired || at < startTime) return false;
                const { mpv, received } = await paired;
                const pairMs = Math.round(received - at);
                const speed = await command("get_property", "speed").catch(() => null);
                const elapsed = Math.round(at - startTime);
                const row = { label, elapsed, time, state, mpv, speed, loads, room, projected, doSeek, seeks, dispatched,
                    raw, rawRoom, rawState, rawAge, pairMs };
                if (results.length % 5 === 0) {
                    const prop = key => command("get_property", key).catch(() => null);
                    const cache = await prop("demuxer-cache-state");
                    row.entry = await prop("playlist/0/id");
                    row.paused = await prop("pause");
                    row.seeking = await prop("seeking");
                    row.buffering = await prop("paused-for-cache");
                    row.buffer = cache?.["cache-duration"];
                    row.ranges = cache?.["seekable-ranges"]?.map(({ start, end }) => [start, end]);
                }
                if (results.length % 90 === 0) console.log(JSON.stringify(row));
                results.push(row);
                if (state !== "Playing" || time < target || time > target + 70 ||
                    ![time, mpv, projected, raw, rawRoom, rawAge].every(Number.isFinite) ||
                    rawState !== 1 || rawAge + pairMs > 400 ||
                    // The slider rounds to tenths. A larger difference
                    // means the UI hasn't consumed the latest observation.
                    Math.abs(time - raw) > 0.050001 ||
                    Math.abs(mpv - raw) > 0.65 || Math.abs(rawRoom - raw) > 0.65 ||
                    Math.abs(mpv - time) > 0.65 || Math.abs(projected - time) > 0.65 ||
                    performance.now() - at > 400) {
                    baseline = null;
                    return false;
                }
                baseline ??= row;
                return elapsed - baseline.elapsed >= duration * 1000 &&
                    raw - baseline.raw > duration && time - baseline.time > duration && mpv - baseline.mpv > duration;
            }, 60000);
            const prop = key => command("get_property", key).catch(() => null);
            console.log(label, {
                ...results.at(-1), alignedAfterMs: baseline.elapsed,
                video: await prop("video-format"), height: await prop("height"),
                audio: await prop("audio-codec-name"), channels: await prop("audio-params/channel-count"),
            });
        }
        action = "play";
        await compare("initial playback", 0, 3);
        await command("seek", 320, "absolute+exact");
        await compare("mpv seek", 319, 6);
        action = "seek";
        await compare("two-minute seek", 119, 8);
    } finally {
        fs.writeFileSync(path.join(output, "positions.json"), JSON.stringify(results, null, 2));
        server.closeAllConnections();
        server.close();
    }
}

module.exports = { check };
