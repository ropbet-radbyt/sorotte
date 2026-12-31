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
async function join(url, name, room = "Casting", context) {
    const { chromium } = require(path.join(modules, "playwright"));
    const browser = context || await chromium.launch({ executablePath: process.env.CAST_BROWSER, args: [
        "--enable-gpu", "--mute-audio", "--autoplay-policy=no-user-gesture-required", "--disable-background-timer-throttling"
    ] });
    browsers.push(browser);
    if (context) await context.pages()[0].waitForTimeout(5000);
    const page = await browser.newPage();
    page.setDefaultTimeout(12000);
    page.on("pageerror", e => console.error(e.message));
    await page.goto(url);
    // A fresh portable Helium profile can reload its first tab during startup.
    // Retry login only if the browser actually replaced the document.
    for (let attempt = 0; ; attempt++) {
        await page.locator("#startup").waitFor({state:"hidden"});
        await page.evaluate(() => { window.testLogin = true; });
        try {
            await page.fill("#name", name);
            await page.fill("#room", room);
            await page.click("#connect");
            await page.click("#cast");
            break;
        } catch (error) {
            if (!context || attempt || await page.evaluate(() => window.testLogin)) throw error;
        }
    }
    return page;
}
function synthetic() {
    navigator.mediaDevices.getDisplayMedia = async () => {
        const canvas = document.createElement("canvas");
        canvas.width = window.patternWidth || 1280;
        canvas.height = window.patternHeight || 720;
        const ctx = canvas.getContext("2d");
        let n = 0;
        setInterval(() => {
            ctx.fillStyle = "hsl(" + (++n % 360) + " 80% 45%)";
            ctx.fillRect(0, 0, canvas.width, canvas.height);
        }, window.patternFps === 60 ? 16 : 33);
        const stream = canvas.captureStream(window.patternFps || 30);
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
    const capabilities = RTCRtpReceiver.getCapabilities.bind(RTCRtpReceiver);
    RTCRtpReceiver.getCapabilities = kind => {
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
    const live = receiver.locator("#castSurface video");
    const playlistSound = await receiver.locator("#volume").inputValue();
    await receiver.click("#playbackStats");
    await receiver.locator("#statsInfo pre").filter({hasText:/Relay +UDP/}).waitFor();
    assert.match(await receiver.locator("#statsInfo pre").innerText(), /1280 × 720/);
    await receiver.click("#statsClose");
    await receiver.click("#castMute");
    assert.ok(await live.evaluate(v => v.muted));
    await receiver.locator("#castVolume").fill("0.35");
    assert.deepEqual(await live.evaluate(v => [v.volume, v.muted]), [0.35, false]);
    await receiver.click("#castPause");
    assert.ok(await live.evaluate(v => v.paused));
    await receiver.click("#castPause");
    assert.ok(await live.evaluate(v => !v.paused));
    await receiver.click("#theater");
    await receiver.locator("#session.theater #castControls").waitFor();
    await receiver.click("#full");
    await receiver.locator("#stage.fullscreen #castSurface").waitFor();
    assert.equal(await live.evaluate(v => getComputedStyle(v).objectFit), "fill");
    await receiver.click("#castAspect");
    assert.equal(await live.evaluate(v => getComputedStyle(v).objectFit), "contain");
    await receiver.click("#full");
    await receiver.locator("#stage:not(.fullscreen)").waitFor();
    await receiver.click("#theater");
    assert.equal(await receiver.locator("#volume").inputValue(), playlistSound);
    assert.ok(await sender.locator("#castVolume").isHidden());
    console.log("Live pause, volume, mute, theater and fullscreen passed.");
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
    assert.equal(await receiver.locator("#transport #theater").count(), 1);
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
        await receiver.click("#playbackStats");
        await receiver.locator("#statsInfo pre").filter({hasText:/Buffer/}).waitFor();
        await receiver.click("#statsClose");
        await sender.click("#toggle");
        for (const p of [sender, receiver]) await p.waitForFunction(() => !original.paused && original.currentTime > frozen + 0.5);
        console.log("Playlist paused during casting and resumed on the same clip.");
    }
    await sender.click("#settingsButton");
    await sender.selectOption("#castResolution", "1080");
    await sender.selectOption("#castFps", "60");
    await sender.selectOption("#castCodec", "AV1");
    await sender.uncheck("#castAudio");
    await click(sender, "Save settings");
    await receiver.click("#settingsButton");
    await receiver.check("#castKeepAspect");
    await receiver.check("#castStats");
    await click(receiver, "Save settings");
    const verifyDefaults = async () => {
        await sender.click("#cast");
        const quality = sender.locator("#castSurface select");
        await quality.first().waitFor();
        assert.deepEqual(await quality.evaluateAll(selects => selects.map(s => s.value)), ["1080", "60", "AV1"]);
        assert.ok(!await sender.locator("#castSurface input[type=checkbox]").isChecked());
        await sender.getByLabel("Resolution").selectOption("720");
        await sender.getByLabel("Frame rate").selectOption("30");
        await sender.getByLabel("Codec").selectOption("H.264");
    };
    await verifyDefaults();
    await sender.evaluate(() => { window.videoOnly = true; window.patternWidth = 960; });
    await click(sender, "Choose window");
    await receiver.click("#castManage");
    await receiver.waitForFunction(() => document.querySelector("#stage #castSurface video").videoWidth >= 640);
    assert.equal(await receiver.locator("#castAspect").getAttribute("aria-pressed"), "true");
    await receiver.locator("#statsInfo pre").filter({hasText:/Relay +UDP/}).waitFor();
    await receiver.click("#statsClose");
    for (const page of [sender, receiver]) {
        await page.waitForFunction(() => {
            const video = document.querySelector("#castSurface video");
            const stage = document.querySelector("#stage");
            const {width, height} = document.querySelector("#castSurface").getBoundingClientRect();
            return video.videoWidth > 0 && Math.abs(width / height - 4/3) < .015 &&
                Math.abs(video.clientHeight - height) < 2 && Math.abs(video.clientWidth - width) < 2 &&
                getComputedStyle(stage).borderRadius === "0px" && getComputedStyle(video).borderRadius === "0px";
        });
    }
    await sender.evaluate(() => source.getVideoTracks()[0].dispatchEvent(new Event("ended")));
    for (const page of [sender, receiver]) {
        await page.locator("#castSurface").waitFor({state:"hidden"});
        await page.locator("#people .streaming").waitFor({state:"detached"});
    }
    assert.ok(await sender.evaluate(() => source.getTracks().every(t => t.readyState === "ended")));
    // The relay limits repeated offers from a single session for two seconds.
    await sender.waitForTimeout(2100);
    await verifyDefaults();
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
