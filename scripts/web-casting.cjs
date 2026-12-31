// Run with debug server/web binaries, release wasm and web npm dependencies.
const path = require("node:path");
const { spawn } = require("node:child_process");
const { once } = require("node:events");
const net = require("node:net");
const assert = require("node:assert/strict");
const modules = path.resolve(process.env.SOROTTE_WEB_NODE_MODULES || "crates/sorotte-web/node_modules");
const jobs = [], browsers = [];
const host = "127.0.0.1";
async function port() {
    const server = net.createServer().listen(0, host);
    await once(server, "listening");
    const port = server.address().port;
    server.close();
    return port;
}
function launch(name, args, settings) {
    const file = path.resolve("target/debug/sorotte-" + name + (process.platform === "win32" ? ".exe" : ""));
    const env = Object.fromEntries(Object.entries(process.env).filter(([key]) => !key.startsWith("SOROTTE_")));
    const p = spawn(file, args, { cwd: "target/debug", windowsHide: true,
        env: { ...env, ...settings }, stdio: ["ignore", "ignore", "inherit"] });
    jobs.push(p);
}
async function join(url, name, room = "Casting") {
    const { chromium } = require(path.join(modules, "playwright"));
    const browser = await chromium.launch({ executablePath: process.env.CAST_BROWSER, args: [
        "--mute-audio", "--autoplay-policy=no-user-gesture-required", "--disable-background-timer-throttling"
    ] });
    browsers.push(browser);
    const page = await browser.newPage();
    page.setDefaultTimeout(12000);
    page.on("pageerror", e => console.error(e.message));
    await page.goto(url);
    await page.fill("#name", name);
    await page.fill("#room", room);
    await page.click("#connect");
    await page.click("#cast");
    return page;
}
function synthetic() {
    navigator.mediaDevices.getDisplayMedia = async () => {
        const canvas = document.createElement("canvas");
        canvas.width = 1280;
        canvas.height = 720;
        const ctx = canvas.getContext("2d");
        let n = 0;
        setInterval(() => {
            ctx.fillStyle = "hsl(" + (++n % 360) + " 80% 45%)";
            ctx.fillRect(0, 0, canvas.width, canvas.height);
        }, 33);
        const stream = canvas.captureStream(30);
        const track = stream.getVideoTracks()[0];
        track.getSettings = () => ({ displaySurface: "window" });
        const audio = new AudioContext({ sampleRate: 48000 });
        const merger = audio.createChannelMerger(2);
        const destination = audio.createMediaStreamDestination();
        merger.connect(destination);
        [750, 1500].forEach((hz, channel) => {
            const osc = audio.createOscillator();
            osc.frequency.value = hz;
            osc.connect(merger, 0, channel);
            osc.start();
        });
        if (!window.videoOnly) stream.addTrack(destination.stream.getAudioTracks()[0]);
        window.source = stream;
        return stream;
    };
}
async function checkMedia(page) {
    await page.waitForFunction(() => document.querySelector("#stage #castSurface video").currentTime > 1);
    const sample = await page.evaluate(async () => {
        const video = document.querySelector("#stage #castSurface video");
        const audio = new AudioContext({ sampleRate: 48000 });
        const splitter = audio.createChannelSplitter(2);
        audio.createMediaStreamSource(video.srcObject).connect(splitter);
        const meters = [0, 1].map(i => {
            const meter = audio.createAnalyser();
            meter.smoothingTimeConstant = 0;
            splitter.connect(meter, i);
            return meter;
        });
        await audio.resume();
        await new Promise(resolve => setTimeout(resolve, 900));
        const levels = meters.map(m => {
            const data = new Float32Array(m.frequencyBinCount);
            m.getFloatFrequencyData(data);
            return [data[32], data[64]];
        });
        return { levels, width: video.videoWidth, frames: video.getVideoPlaybackQuality().totalVideoFrames };
    });
    console.log(sample);
    assert.ok(sample.width >= 640 && sample.frames > 8);
    for (const [i, values] of sample.levels.entries()) {
        assert.ok(values[i] > -95 && values[i] - values[1-i] > 20, "expected distinct stereo channels");
    }
}
async function start(mediaPort = 0) {
    const tcp = await port(), web = await port();
    const url = "http://" + host + ":" + web;
    launch("server", ["--ipv4-only", "--interface-ipv4", host, "--port", String(tcp)],
        mediaPort ? { SOROTTE_CAST_BIND: host + ":" + mediaPort } : {});
    launch("web", [], { SOROTTE_WEB_LISTEN: host + ":" + web, SOROTTE_WEB_SERVER: host + ":" + tcp,
        SOROTTE_WEB_ORIGIN: url, SOROTTE_WEB_NODE_MODULES: modules, SOROTTE_WEB_DESKTOP_SERVER: "0" });
    for (let i = 0; i < 50; i++) {
        if (await fetch(url).catch(() => false)) return { tcp, url };
        await new Promise(resolve => setTimeout(resolve, 100));
    }
    throw Error("Web preview did not start");
}
function plainOpus() {
    const capabilities = RTCRtpSender.getCapabilities.bind(RTCRtpSender);
    RTCRtpSender.getCapabilities = kind => {
        const caps = capabilities(kind);
        caps.codecs = caps.codecs.filter(c => c.mimeType !== "audio/red");
        return caps;
    };
}
async function checkPickerRecovery(sender, click) {
    await sender.evaluate(() => {
        const capture = navigator.mediaDevices.getDisplayMedia;
        navigator.mediaDevices.getDisplayMedia = options => {
            window.options = options;
            if (!options.audio) return capture();
            return new Promise(resolve => {
                window.finishPick = async () => {
                    window.late = await capture();
                    resolve(late);
                };
            });
        };
    });
    await click(sender, "Choose window");
    await sender.getByText(/If the picker closed/).waitFor({ timeout: 16000 });
    assert.equal(await sender.evaluate(() => options.windowAudio), "window");
    assert.equal(await sender.getByText("Start sharing").count(), 0);
    await click(sender, "Close");
    await sender.click("#cast");
    await sender.evaluate(() => window.finishPick());
    await sender.waitForFunction(() => late.getTracks().every(t => t.readyState === "ended"));
    assert.ok(await sender.evaluate(() => !window.publisher));
    await sender.evaluate(() => {
        document.querySelector("#stage #castSurface video").play = () => new Promise(() => {});
    });
    await click(sender, "Choose without audio");
    await sender.getByText(/Starting capture/).waitFor();
    assert.deepEqual(await sender.evaluate(() => [
        options.audio, options.windowAudio, source.getAudioTracks().length
    ]), [false, "exclude", 0]);
    await sender.getByText(/Capture did not start/).waitFor({ timeout: 16000 });
    assert.ok(await sender.evaluate(() => source.getTracks().every(t => t.readyState === "ended")));
    await sender.evaluate(() => { delete document.querySelector("#stage #castSurface video").play; });
    await sender.evaluate(synthetic);
    console.log("Stalled picker, late capture and preview timeout passed.");
}
async function run() {
    const { url } = await start();
    const sender = await join(url, "Sender");
    const receiver = await join(url, "Viewer");
    await sender.evaluate(() => {
        window.RTCPeerConnection = class extends RTCPeerConnection {
            constructor(...args) {
                super(...args);
                window.publisher = this;
            }
        };
    });
    // The stress tests exercise RED. Keep plain Opus interoperability covered too.
    await receiver.evaluate(plainOpus);
    await sender.evaluate(synthetic);
    const click = (page, name) => page.getByRole("button", { name, exact: true }).click();
    await checkPickerRecovery(sender, click);
    await click(receiver, "Close");
    for (const enabled of [false, true]) {
        await receiver.click("#settingsButton");
        const toggle = receiver.locator("#castingEnabled");
        assert.equal(await toggle.isChecked(), !enabled);
        await toggle.setChecked(enabled);
        await click(receiver, "Save settings");
        await receiver.locator("#cast").waitFor({ state: enabled ? "visible" : "hidden" });
    }
    const clip = process.env.SOROTTE_CAST_TEST_CLIP;
    if (clip) {
        const { chooseFiles } = require("./web-sources.cjs");
        await click(sender, "Close");
        await chooseFiles(sender, clip);
        await receiver.locator("#items button[aria-current=true]").waitFor();
        await chooseFiles(receiver, clip);
        for (const p of [sender, receiver]) {
            await p.waitForFunction(() => document.querySelector("#video").readyState >= 2);
            await p.evaluate(() => { window.original = document.querySelector("#video"); });
        }
        await sender.click("#toggle");
        for (const p of [sender, receiver]) await p.waitForFunction(() => !original.paused && original.currentTime > 1);
        await sender.click("#cast");
    }
    await click(sender, "Choose window");
    await receiver.getByText("Sender is sharing", {exact:true}).waitFor();
    assert.equal(await receiver.locator("#stage #castSurface video").count(), 0);
    await receiver.locator("#people .streaming").click();
    await checkMedia(receiver);
    if (clip) {
        for (const p of [sender, receiver]) {
            assert.ok(await p.evaluate(() => original.paused && original.currentTime > 0.5));
            await p.evaluate(() => { window.frozen = original.currentTime; });
            await p.locator("#video").waitFor({ state: "hidden" });
            await p.locator("#stage #castSurface video").waitFor();
        }
    }
    await sender.waitForFunction(async () => {
        const stats = await window.publisher.getStats();
        const video = Array.from(stats.values()).filter(r =>
            r.type === "outbound-rtp" && r.kind === "video" && r.framesEncoded > 0);
        return video.some(r => r.mid === "0" && r.frameHeight === 720) &&
            video.some(r => r.mid === "2" && r.frameHeight === 360);
    });
    await sender.locator("#castWho").getByText(/1 watching/).waitFor();
    await receiver.click("#castStop");
    await receiver.locator("#castSurface").waitFor({state:"hidden"});
    await sender.locator("#castWho").getByText(/0 watching/).waitFor();
    await sender.click("#castStop");
    await receiver.locator("#cast").waitFor();
    assert.ok(await sender.evaluate(() => source.getTracks().every(t => t.readyState === "ended")));
    if (clip) {
        for (const p of [sender, receiver]) {
            await p.locator("#video").waitFor();
            assert.ok(await p.evaluate(() => original === document.querySelector("#video") &&
                original.paused && Math.abs(original.currentTime - frozen) < 0.2));
        }
        await sender.click("#toggle");
        for (const p of [sender, receiver]) await p.waitForFunction(() => !original.paused && original.currentTime > frozen + 0.5);
        console.log("Playlist paused during casting and resumed on the same clip.");
    }
    await sender.click("#cast");
    await sender.evaluate(() => { window.videoOnly = true; });
    await click(sender, "Choose without audio");
    await receiver.click("#castManage");
    await receiver.waitForFunction(() => document.querySelector("#stage #castSurface video").videoWidth >= 640);
    await sender.evaluate(() => source.getVideoTracks()[0].dispatchEvent(new Event("ended")));
    for (const page of [sender, receiver]) {
        await page.locator("#castSurface").waitFor({state:"hidden"});
        await page.locator("#people .streaming").waitFor({state:"detached"});
    }
    assert.ok(await sender.evaluate(() => source.getTracks().every(t => t.readyState === "ended")));
    // The relay limits repeated offers from a single session for two seconds.
    await sender.waitForTimeout(2100);
    await sender.click("#cast");
    await click(sender, "Choose without audio");
    await receiver.click("#castManage");
    await receiver.waitForFunction(() => document.querySelector("#stage #castSurface video").videoWidth >= 640);
    await sender.close();
    await receiver.locator("#castSurface").waitFor({state:"hidden"});
    console.log("Video-only cast and presenter disconnect passed.");
}
async function cleanup() {
    await Promise.all(browsers.map(b => b.close()));
    for (const job of jobs) job.kill();
}
module.exports = { start, join, synthetic, cleanup, plainOpus, checkMedia };
if (require.main === module) run().catch(e => { console.error(e); process.exitCode = 1; }).finally(cleanup);
