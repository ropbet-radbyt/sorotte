// Real WebRTC negotiation and playback through the local relay. Set CAST_BROWSER
// to an executable that exposes the codec(s) named on the command line.
const assert = require("node:assert/strict");
const { start, join, synthetic, cleanup, checkMedia } = require("./web-casting.cjs");

async function test(url, codec) {
    const room = "Codec-" + codec;
    const sender = await join(url, "Sender", room);
    const viewer = await join(url, "Viewer", room);
    const limited = await join(url, "Limited", room);
    await limited.getByRole("button", { name:"Close", exact:true }).click();
    // Simulate a receiver with a smaller buffer, and exercise the actual
    // encoder/decoder rather than trusting that codec discovery is correct.
    await limited.evaluate(() => {
        const send = WebSocket.prototype.send;
        WebSocket.prototype.send = function(data) {
            const frame = JSON.parse(data);
            const request = frame.Set?.sorotteCastV2;
            if (request?.op === "join") delete request.fullHd;
            return send.call(this, JSON.stringify(frame));
        };
    });
    await sender.evaluate(synthetic);
    await sender.evaluate(() => { window.patternWidth = 1920; window.patternHeight = 1080; });
    await sender.getByLabel("Resolution").selectOption("1080");
    await viewer.getByRole("button", { name:"Close", exact:true }).click();
    const choice = sender.getByLabel("Codec");
    await choice.waitFor();
    assert.equal(await choice.inputValue(), "H.264");
    const enabled = await choice.evaluate((select, name) =>
        [...select.options].some(o => o.value === name && !o.disabled), codec);
    assert.ok(enabled, codec + " unavailable in this browser");
    await choice.selectOption(codec);
    await sender.getByRole("button", { name:"Choose window", exact:true }).click();
    if (codec !== "H.264") {
        // Missing receive capability must give an actionable error without
        // consuming a viewer slot. Restore it and retry the same broadcast.
        await viewer.evaluate(() => {
            window.originalCaps = RTCRtpReceiver.getCapabilities;
            RTCRtpReceiver.getCapabilities = kind => kind === "video" ?
                { codecs: [] } : window.originalCaps.call(RTCRtpReceiver, kind);
        });
        await viewer.locator("#people .streaming").click();
        await viewer.locator("#castSurface [role=alert]").filter({hasText:"cannot play " + codec}).waitFor();
        await viewer.evaluate(() => { RTCRtpReceiver.getCapabilities = window.originalCaps; });
    }
    await Promise.all([viewer, limited].map(page => page.locator("#people .streaming").click()));
    await Promise.all([viewer, limited].map(checkMedia));
    for (const [page,height] of [[viewer,1080],[limited,360]]) {
        await page.waitForFunction(h => document.querySelector("#castSurface video")?.videoHeight === h,height);
    }
    await viewer.click("#playbackStats");
    const stats = viewer.locator("#statsInfo pre");
    await stats.filter({hasText:codec.replace(".", "")}).waitFor();
    console.log(codec, await stats.innerText());
    await sender.click("#castStop");
    await viewer.locator("#castSurface").waitFor({state:"hidden"});
    await sender.close();
    await viewer.close();
    await limited.close();
}

async function run() {
    const { url } = await start();
    const codecs = process.argv.slice(2);
    for (const codec of codecs.length ? codecs : ["H.264", "AV1", "H.265"]) await test(url, codec);
}
run().catch(e => { console.error(e); process.exitCode = 1; }).finally(cleanup);
