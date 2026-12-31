// Run from the workspace root. Requires the web-casting.cjs prerequisites and
// HELIUM_BIN. Each policy is applied only to a fresh, disposable test profile.
const fs = require("node:fs");
const path = require("node:path");
const assert = require("node:assert/strict");
const { chromium } = require(path.resolve(process.env.SOROTTE_WEB_NODE_MODULES || "crates/sorotte-web/node_modules", "playwright"));
const { start, join, synthetic, cleanup, checkMedia } = require("./web-casting.cjs");

const profiles = [];
async function helium(url, name, policy) {
    const profile = fs.mkdtempSync(path.resolve("target", "helium-cast-"));
    profiles.push(profile);
    fs.mkdirSync(path.join(profile, "Default"));
    fs.writeFileSync(path.join(profile, "Default", "Preferences"), JSON.stringify({
        webrtc: { ip_handling_policy: policy }
    }));
    const context = await chromium.launchPersistentContext(profile, {
        executablePath: process.env.HELIUM_BIN, chromiumSandbox: true, ignoreDefaultArgs: true,
        args: ["--headless=new", "--remote-debugging-pipe", "--no-first-run", "--no-default-browser-check",
            "--user-data-dir=" + profile, "--mute-audio", "--autoplay-policy=no-user-gesture-required", "about:blank"]
    });
    const page = await join(url, name, "Casting", context);
    await page.getByRole("button", {name:"Close", exact:true}).click();
    await page.evaluate(() => {
        window.RTCPeerConnection = class extends RTCPeerConnection {
            constructor(...args) {
                super(...args);
                window.pc = this;
            }
            setRemoteDescription(answer) {
                // Emulate an old UDP-only deployment on a second join.
                if (window.udpOnly) answer.sdp = answer.sdp.replace(/^a=candidate:.* tcp .*\r\n/gim, "");
                return super.setRemoteDescription(answer);
            }
        };
    });
    return page;
}
async function verify(page, protocol) {
    await page.locator("#people .streaming").click();
    await page.waitForFunction(() => document.querySelector("#castSurface video")?.videoHeight === 1080);
    await checkMedia(page);
    await page.click("#playbackStats");
    await page.locator("#statsInfo pre").filter({hasText:new RegExp("Relay +" + protocol.toUpperCase())}).waitFor();
    const inspect = () => page.evaluate(async () => {
        const rows = await window.pc.getStats();
        const all = [...rows.values()];
        const pair = rows.get(all.find(r => r.type === "transport").selectedCandidatePairId);
        const remote = rows.get(pair.remoteCandidateId);
        const inbound = all.find(r => r.type === "inbound-rtp" && r.kind === "video");
        return { protocol:remote.protocol, width:inbound.frameWidth, height:inbound.frameHeight,
            frames:inbound.framesDecoded, time:inbound.timestamp,
            local:all.filter(r => r.type === "local-candidate").map(r => r.protocol) };
    });
    const a = await inspect();
    await page.waitForTimeout(4000);
    const b = await inspect();
    assert.equal(b.protocol, protocol);
    if (protocol === "tcp") assert.ok(!b.local.includes("udp"));
    assert.equal(b.width, 1920);
    assert.equal(b.height, 1080);
    const fps = (b.frames - a.frames) * 1000 / (b.time - a.time);
    console.log(protocol, b.width, b.height, fps.toFixed(1), "decoded fps");
    assert.ok(fps > 30, "60 fps selection should exceed 30 fps on a capable test host");
    const text = await page.locator("#statsInfo pre").innerText();
    assert.match(text,/1920 \u00d7 1080/);
    assert.doesNotMatch(text,/127\.0\.0\.1|ice-pwd|candidate:/);
}

async function test() {
    assert.ok(process.env.HELIUM_BIN, "Set HELIUM_BIN to the Helium executable.");
    const {url} = await start();
    const sender = await join(url, "Presenter");
    const tcp = await helium(url, "TCP", "disable_non_proxied_udp");
    const udp = await helium(url, "UDP", "default_public_interface_only");
    await sender.evaluate(synthetic);
    await sender.evaluate(() => {
        window.patternWidth = 1920;
        window.patternHeight = 1080;
        window.patternFps = 60;
    });
    await sender.getByLabel("Resolution").selectOption("1080");
    await sender.getByLabel("Frame rate").selectOption("60");
    await sender.getByRole("button",{name:"Choose window",exact:true}).click();
    await Promise.all([verify(tcp,"tcp"), verify(udp,"udp")]);
    await tcp.click("#castStop");
    await tcp.evaluate(() => { window.udpOnly = true; });
    await tcp.locator("#people .streaming").click();
    await tcp.getByText(/This server has no TCP fallback/).waitFor({timeout:16000});
    await udp.waitForFunction(() => window.pc.connectionState === "connected");
    await tcp.evaluate(() => { window.udpOnly = false; });
    await tcp.getByRole("button",{name:"Watch",exact:true}).last().click();
    await checkMedia(tcp);
    await sender.click("#castStop");
    for (const p of [tcp, udp]) await p.locator("#castSurface").waitFor({state:"hidden"});
    console.log("TCP fallback, UDP preference, actionable failure, rejoin and cleanup passed.");

    // Reverse roles and simulate a viewer with the original 720p frame buffer.
    await udp.evaluate(() => {
        const send = WebSocket.prototype.send;
        WebSocket.prototype.send = function(data) {
            const frame = JSON.parse(data);
            const request = frame.Set?.sorotteCastV2;
            if (request?.op === "join") delete request.fullHd;
            return send.call(this, JSON.stringify(frame));
        };
    });
    await tcp.click("#cast");
    await tcp.evaluate(synthetic);
    await tcp.evaluate(() => {
        window.patternWidth = 1920;
        window.patternHeight = 1080;
    });
    await tcp.getByLabel("Resolution").selectOption("1080");
    await tcp.getByRole("button",{name:"Choose window",exact:true}).click();
    await udp.locator("#people .streaming").click();
    await checkMedia(udp);
    assert.equal(await udp.locator("#castSurface video").evaluate(video => video.videoHeight), 360);
    assert.equal(await tcp.evaluate(async () => {
        const rows = await window.pc.getStats();
        const transport = [...rows.values()].find(r => r.type === "transport" && r.selectedCandidatePairId);
        return rows.get(rows.get(transport.selectedCandidatePairId).remoteCandidateId).protocol;
    }), "tcp");
    await tcp.click("#castStop");
    await udp.locator("#castSurface").waitFor({state:"hidden"});
    console.log("Helium TCP publishing and legacy viewer layer passed.");
}
test().catch(e => { console.error(e); process.exitCode = 1; }).finally(async () => {
    await cleanup();
    for (const profile of profiles) fs.rmSync(profile, {recursive:true, force:true, maxRetries:5});
});
