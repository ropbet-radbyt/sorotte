// End-to-end test. Shape encrypted UDP outside Sorotte, never select a layer.
const dgram = require("node:dgram");
const fs = require("node:fs");
const { once } = require("node:events");
const { setTimeout: sleep } = require("node:timers/promises");
const { start, join, synthetic, cleanup, plainOpus, checkMedia } = require("./web-casting.cjs");
const host = "127.0.0.1";
const paths = [];
const now = () => performance.now();

async function socket() {
    const udp = dgram.createSocket("udp4");
    udp.bind(0, host);
    await once(udp, "listening");
    return udp;
}

async function link(serverPort, seed) {
    const udp = await socket();
    let viewer, freeAt = 0, lastDue = 0, closed = false;
    const totals = { packets: 0, bytes: 0, overflow: 0, random: 0, red: 0 };
    const path = { port: udp.address().port, totals, profile: {}, close() { closed = true; udp.close(); } };
    paths.push(path);
    function deliver(data, port, wait) {
        if (wait < 1) udp.send(data, port, host);
        else setTimeout(() => { if (!closed) udp.send(data, port, host); }, wait);
    }
    udp.on("message", (data, remote) => {
        if (remote.address !== host) return;
        const { kbps, delay = 0, loss = 0 } = path.profile;
        if (remote.port !== serverPort) {
            viewer ??= remote.port;
            if (remote.port === viewer) deliver(data, serverPort, delay);
            return;
        }
        if (!viewer) return;
        totals.packets++;
        // The SRTP payload is encrypted but its RTP payload type is visible.
        if (data.length >= 12 && (data[0] >> 6) === 2 &&
            (data[1] & 127) === path.redType) totals.red++;
        const t = now();
        // Bounded FIFO with 120 ms of serialization backlog. Include IPv4/UDP overhead.
        const end = Math.max(t, freeAt) + (kbps ? 8 * (data.length + 28) / kbps : 0);
        if (kbps && end - t > 120) { totals.overflow++; return; }
        freeAt = end;
        seed = (Math.imul(seed, 1664525) + 1013904223) >>> 0;
        if (seed / 2 ** 32 < loss) { totals.random++; return; }
        lastDue = Math.max(lastDue, end + delay);
        totals.bytes += data.length;
        deliver(data, viewer, lastDue - t);
    });
    return path;
}

// Keep this UDP shaping trial on its proxy. TCP fallback is covered in cast-transport.cjs.
function observe({ port, serverPort }) {
    window.RTCPeerConnection = class extends RTCPeerConnection {
        constructor(...args) {
            super(...args);
            window.receiver = this;
        }
        setRemoteDescription(answer) {
            const sdp = answer.sdp.replace(/^a=candidate:.* tcp .*\r\n/gim, "").replace(/^(a=candidate:\S+ \d+ udp \d+ 127\.0\.0\.1 )(\d+) /gim,
                (_, prefix, original) => prefix + (Number(original) === serverPort ? port : original) + " ");
            return super.setRemoteDescription({ type: answer.type, sdp });
        }
    };
}

async function sample(selector = "#castSurface video") {
    const pc = window.receiver;
    const video = document.querySelector(selector);
    if (!pc) return {};
    const stats = await pc.getStats();
    const info = { state: pc.connectionState, height: video.videoHeight, time: video.currentTime };
    const red = pc.remoteDescription?.sdp.match(/^a=rtpmap:(\d+) red\/48000/im);
    if (red) info.redType = Number(red[1]);
    for (const r of stats.values()) {
        if (r.type === "transport" && r.selectedCandidatePairId) {
            const pair = stats.get(r.selectedCandidatePairId);
            info.port = stats.get(pair.remoteCandidateId)?.port;
            info.rtt = pair.currentRoundTripTime;
        }
        if (r.type !== "inbound-rtp") continue;
        if (r.kind === "video") Object.assign(info, {
            codec: stats.get(r.codecId)?.mimeType, decoded: r.frameHeight, frames: r.framesDecoded,
            lost: r.packetsLost, bytes: r.bytesReceived, freezes: r.freezeCount,
            frozen: r.totalFreezesDuration, dropped: r.framesDropped, keys: r.keyFramesDecoded
        });
        if (r.kind === "audio") Object.assign(info, {
            audio: stats.get(r.codecId)?.mimeType, samples: r.totalSamplesReceived,
            concealed: r.concealedSamples, audioLost: r.packetsLost, audioBytes: r.bytesReceived,
            concealmentEvents: r.concealmentEvents, discarded: r.packetsDiscarded,
            bufferDelay: r.jitterBufferDelay, emitted: r.jitterBufferEmittedCount
        });
    }
    return info;
}

function motion(objects) {
    const capture = HTMLCanvasElement.prototype.captureStream;
    HTMLCanvasElement.prototype.captureStream = function (...args) {
        const ctx = this.getContext("2d");
        // A changing solid color alone would leave both layers below the link cap.
        const fill = ctx.fillRect.bind(ctx);
        let n = 0;
        ctx.fillRect = (...rect) => {
            fill(...rect);
            for (let i = 0; i < objects; i++) {
                ctx.fillStyle = "hsl(" + (i * 17 % 360) + " 75% 50%)";
                fill((i * 73 + n * (i % 9 + 1)) % 1280, (i * 137 + n * (i % 7)) % 720, 28, 24);
            }
            n++;
        };
        return capture.apply(this, args);
    };
}

const rotate = process.argv.includes("--rotate");
const [a, b, c] = rotate ? "DEF" : "ABC";
const first = { [a]: { kbps: 900 } };
const second = { [b]: { kbps: 1050, delay: 20 } };
const lossy = { [c]: { loss: 0.06, delay: 15 } };
const phases = [
    ["baseline", 6, {}],
    ["cap " + a, 10, first],
    ["cap " + a + "+" + b, 10, { ...first, ...second }],
    ["release " + a, 15, second],
    ["release " + b + ", loss " + c, 15, lossy],
    ["recover", 20, {}]
];

async function measure(viewers, filename, presenter) {
    const rows = [];
    const names = viewers.map((_, i) => String.fromCharCode(65 + i));
    const report = { names, phases, rows, versions: viewers.map(p => p.context().browser().version()) };
    report.started = Date.now();
    const begin = now();
    for (const [phase, seconds, profiles] of phases) {
        const since = now();
        paths.forEach((p, i) => { p.profile = profiles[names[i]] || {}; });
        let previous;
        while (now() - since < seconds * 1000) {
            const values = await Promise.all(viewers.map(p => p.evaluate(sample)));
            const source = await presenter?.evaluate(sample);
            const t = now();
            const row = { phase, t: Math.round(t - begin), ms: Math.round(t - since), values, source };
            values.forEach((v, i) => {
                if (v.port !== paths[i].port) {
                    fs.writeFileSync(filename, JSON.stringify(report));
                    throw Error("Unexpected ICE path for " + names[i] + " at " + row.t + "ms " +
                        JSON.stringify(values.map(x => [x.state, x.height, !!x.port])));
                }
                delete v.port;
                paths[i].redType = v.redType;
                v.network = { ...paths[i].totals };
            });
            rows.push(row);
            const layers = values.map(x => x.height).join("/");
            if (layers !== previous) console.log(row.t, phase, layers);
            previous = layers;
            await sleep(480);
        }
        fs.writeFileSync(filename, JSON.stringify(report));
    }
    return report;
}

async function setup(count) {
    const reserve = await socket();
    const serverPort = reserve.address().port;
    reserve.close();
    const { url, tcp } = await start(serverPort);
    const viewers = [];
    for (let i = 0; i < count; i++) {
        const page = await join(url, "Viewer" + String.fromCharCode(65 + i));
        const path = await link(serverPort, 500 + i);
        await page.evaluate(observe, { port: path.port, serverPort });
        await page.locator("#castSurface").getByRole("button",{name:"Close", exact:true}).click();
        viewers.push(page);
    }
    return { url, tcp, viewers };
}
async function ready(viewers) {
    const deadline = now() + 25000;
    while (now() < deadline) {
        const samples = await Promise.all(viewers.map(p => p.evaluate(sample)));
        if (samples.every(v => v.height === 720 && v.decoded === 720 && v.time > 1)) return;
        await sleep(250);
    }
    throw Error("Viewers never reached 720p together");
}
async function finish() {
    paths.forEach(p => p.close());
    await cleanup();
}

// Compare the same live source with and without RED. The random loss is
// per datagram, so record how many audio packets each viewer actually lost.
async function compareAudio(viewers) {
    const sampleAll = () => Promise.all(viewers.map(p => p.evaluate(sample)));
    const before = await sampleAll();
    paths.forEach((path, i) => {
        path.redType = before[i].redType;
        path.profile = { loss: 0.06, delay: 15 };
    });
    await sleep(14000);
    await Promise.all(viewers.map(checkMedia));
    const after = await sampleAll();
    for (const [i, path] of paths.entries()) {
        const diff = key => after[i][key] - before[i][key];
        const red = path.totals.red;
        console.log(i ? "Plain Opus" : "Opus with RED", {
            red, lost: diff("audioLost"), concealedMs: Math.round(diff("concealed") / 48)
        });
        if ((red > 0) !== (i === 0) || !(diff("audioLost") > 0 && diff("samples") > 0)) {
            throw Error("Audio comparison did not exercise both paths under loss");
        }
    }
}

async function run() {
    const desktop = process.argv.includes("--desktop");
    const audio = !desktop && process.argv.includes("--audio");
    const count = audio ? 2 : (desktop || rotate || process.argv.includes("--six")) ? 6 : 4;
    const dense = process.argv.includes("--dense");
    const source = desktop ? "desktop" : dense ? "dense" : "web";
    const file = "target/cast-stress-" + source + (rotate ? "-rotated" : "") + ".json";
    const { url, tcp, viewers } = await setup(count);
    if (desktop) {
        console.log("Join room Casting at 127.0.0.1:" + tcp + " with the Windows client.");
        console.log("Share a 1280x720 moving window with audio via /cast. ViewerA through ViewerF will join.");
        await Promise.all(viewers.map(p => p.locator("#castManage").click({ timeout: 120000 })));
        await Promise.all(viewers.map(p => p.getByText("Leave cast").waitFor({ timeout: 120000 })));
        await ready(viewers);
        verify(await measure(viewers, file));
        return;
    }
    const sender = await join(url, "Presenter");
    if (audio) await viewers[1].evaluate(plainOpus);
    await sender.evaluate(motion, dense ? 800 : 100);
    await sender.evaluate(synthetic);
    const click = (page, name) => page.getByRole("button", { name, exact: true }).click();
    await click(sender, "Choose window");
    for (const page of viewers) await page.click("#castManage");
    await ready(viewers);
    if (audio) {
        await compareAudio(viewers);
        await sender.click("#castStop");
        return;
    }
    const report = await measure(viewers, file);
    await sender.click("#castStop");
    verify(report);
}
module.exports = { setup, ready, measure, finish, phases, socket, link, sample, verify };
if (require.main === module) {
    if (process.argv[2] && !process.argv[2].startsWith("--")) verify(JSON.parse(fs.readFileSync(process.argv[2])));
    else run().catch(e => { console.error(e); process.exitCode = 1; }).finally(finish);
}

function verify({ rows, phases, names }) {
    const failures = [];
    let previous = {};
    for (const [phase, seconds, profiles] of phases) {
        const samples = rows.filter(r => r.phase === phase);
        if (!samples.length || samples.at(-1).ms < seconds * 1000 - 1100) {
            failures.push(phase + " incomplete");
            continue;
        }
        const result = [];
        for (const [i, name] of names.entries()) {
            const expected = profiles[name] ? 360 : 720;
            const changed = !!profiles[name] !== !!previous[name];
            const matches = r => r.values[i].height === expected && r.values[i].decoded === expected;
            const stable = samples.findLastIndex(r => !matches(r)) + 1;
            const settled = samples[stable]?.ms ?? Infinity;
            const final = samples.filter(r => r.ms >= (seconds - 3) * 1000);
            const first = final[0]?.values[i], last = final.at(-1)?.values[i];
            const label = phase + " / " + name;
            if (!changed && stable > 0) {
                failures.push(label + " changed quality without a network change");
            } else if (settled > (seconds - 3) * 1000) {
                failures.push(label + " did not settle at " + expected + "p by " + (seconds - 3) + "s");
            }
            const profile = profiles[name];
            const start = samples[0].values[i].network;
            const end = samples.at(-1).values[i].network;
            if (profile?.loss && end.random === start.random) {
                failures.push(label + " loss injection was ineffective");
            }
            if (profile?.loss && last?.redType !== undefined && end.red === start.red) {
                failures.push(label + " no redundant audio packets under loss");
            }
            if (profile?.kbps && (end.bytes - start.bytes) * 8 > profile.kbps * samples.at(-1).ms * 1.05) {
                failures.push(label + " exceeded the configured cap");
            }
            if (samples.some(({ values }) => {
                const v = values[i];
                return v.state !== "connected" || v.codec !== "video/H264" || v.audio !== "audio/opus";
            }) || final.length < 4 || !(last.frames > first.frames && last.samples > first.samples &&
                last.time > first.time && last.network.bytes > first.network.bytes)) {
                failures.push(label + " missing media");
            }
            result.push(name + "=" + (last?.height ?? "?") + (changed ? "@" + settled + "ms" : ""));
        }
        console.log(phase, result.join(" "));
        previous = profiles;
    }
    for (const [i, name] of names.entries()) {
        const first = rows[0].values[i], last = rows.at(-1).values[i];
        const diff = key => last[key] - first[key];
        // A single average hides the cost of a complex scene on the fallback
        // encoder. Exclude sample intervals that straddle a layer change.
        const layerFps = height => {
            let frames = 0, elapsed = 0;
            for (let j = 1; j < rows.length; j++) {
                const a = rows[j - 1].values[i], b = rows[j].values[i];
                if (a.height !== height || b.height !== height) continue;
                frames += b.frames - a.frames;
                elapsed += rows[j].t - rows[j - 1].t;
            }
            return elapsed ? +(1000 * frames / elapsed).toFixed(1) : null;
        };
        // A viewer can briefly promote and drop again before the phase's
        // final three seconds. Count every displayed change across boundaries.
        const switches = rows.filter((row, j) => j > 0 &&
            row.values[i].height !== rows[j - 1].values[i].height).length;
        const expected = phases.filter((phase, j) =>
            !!phase[2][name] !== !!phases[j - 1]?.[2][name]).length;
        if (switches !== expected) {
            failures.push(name + " displayed " + switches + " layer changes, expected " + expected);
        }
        console.log(name, {
            switches,
            fps: +(1000 * diff("frames") / (rows.at(-1).t - rows[0].t)).toFixed(1),
            highFps: layerFps(720), lowFps: layerFps(360),
            freezes: diff("freezes"), frozenMs: Math.round(diff("frozen") * 1000),
            concealedMs: Math.round(diff("concealed") / 48), lostVideo: diff("lost"),
            ...(last.emitted !== undefined && {
                avgAudioBufferMs: Math.round(1000 * diff("bufferDelay") / diff("emitted")),
                concealmentEvents: diff("concealmentEvents"), discarded: diff("discarded"),
                redundantAudio: last.network.red
            }),
            lostAudio: diff("audioLost"), overflow: last.network.overflow, random: last.network.random
        });
    }
    if (failures.length) {
        console.error(failures);
        process.exitCode = 1;
    }
}
