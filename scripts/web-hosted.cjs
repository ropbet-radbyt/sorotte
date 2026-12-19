// Opt-in post-deployment check. Two empty browser profiles in a random room.
// No saved browser data, server password or local gateway is required.
const assert = require("node:assert/strict");
const { randomBytes } = require("node:crypto");
const { chromium } = require("../crates/sorotte-web/node_modules/playwright");
const { options, origin: preview, checkGateway } = require("./web-qa-profile.cjs");

async function main(origin, desktopEndpoint) {
    const url = new URL(origin);
    assert.equal(url.protocol, "https:");
    assert.equal(url.origin, origin);
    const room = "Sorotte-QA-" + randomBytes(7).toString("hex");
    const browser = await chromium.launch(options());
    const viewers = [];
    const errors = [];
    async function join(name, link, hosted = true, remote = false) {
        const page = await browser.newPage();
        viewers.push(page);
        page.setDefaultTimeout(25000);
        const sockets = [];
        page.on("websocket", socket => sockets.push(socket.url()));
        page.on("pageerror", error => errors.push(error.name));
        await page.goto(link);
        await page.waitForSelector("#connect:enabled");
        assert.equal(await page.inputValue("#room"), room);
        assert.equal(await page.inputValue("#roomServer"), hosted ? "hosted" : desktopEndpoint);
        await page.fill("#name", name);
        if (remote) await page.check("#remoteOnly");
        await page.click("#connect");
        await page.waitForSelector("#session:visible, #joinError:not(:empty)");
        assert(await page.isVisible("#session"), "Could not join " + name);
        assert.equal(await page.innerText("#roomTitle"), room);
        if (hosted) {
            assert(sockets.includes(origin.replace("https:", "wss:") + "/session"));
            assert.equal(page.url(), origin + "/#room=" + room);
        }
        return page;
    }
    try {
        const alice = await join("WebOwner", origin + "/#room=" + room);
        const invite = alice.url();
        const player = await alice.locator('meta[name="sorotte-player"]').getAttribute("content");
        assert.equal(new URL(player).protocol, "https:");
        assert.notEqual(new URL(player).hostname, url.hostname);
        for (const address of [player + "/", player + "/session", origin + "/youtube-player"]) {
            const response = await alice.request.get(address);
            assert.equal(response.status(), 403);
        }
        console.log("Hosted sign-in, WSS and isolated player routes passed.");
        if (desktopEndpoint) {
            await checkGateway(desktopEndpoint);
            const peer = await join("DesktopRoute", preview + "/#room=" + room, false);
            await alice.locator("#people").getByText("DesktopRoute", { exact: false }).first().waitFor();
            await peer.click("#leave");
            console.log("Independent desktop server route joined the same room.");
        }
        await alice.click("#empty .youtube");
        await alice.fill("#youtubeUrl", "https://youtu.be/aqz-KE-bpKQ");
        await alice.click("#youtubeForm button");
        await alice.waitForSelector("#items button");
        const bob = await join("WebGuest", invite);
        await bob.waitForSelector("#items button");
        await bob.fill("#message", "Hosted room check");
        await bob.press("#message", "Enter");
        await alice.locator("#log").getByText(/Hosted room check/).first().waitFor();
        console.log("Fresh guest followed the invite, received the playlist and sent chat.");
        for (const page of [alice, bob]) {
            await page.waitForSelector("#toggle:enabled");
            assert(page.frames().some(frame => frame.url() === player + "/youtube-player"));
        }
        await alice.click("#toggle");
        for (const page of [alice, bob]) {
            await page.waitForFunction(() => !document.querySelector("#resume").hidden ||
                Number(document.querySelector("#position").value) > 1);
            if (await page.isVisible("#resume")) await page.click("#resume");
            await page.waitForFunction(() => Number(document.querySelector("#position").value) > 2);
        }
        await bob.click("#toggle");
        await alice.waitForFunction(() => document.querySelector("#status").textContent === "Paused");
        const remote = await join("WebRemote", invite, true, true);
        await remote.waitForSelector("#toggle:enabled");
        assert.equal(remote.frames().length, 1);
        assert.equal(await remote.locator("video").evaluate(video => video.currentSrc), "");
        const before = Number(await alice.inputValue("#position"));
        await remote.click("#ahead");
        await alice.waitForFunction(before => Number(document.querySelector("#position").value) > before + 8, before);
        console.log("A remote-only tab sought without opening the YouTube player.");
        await remote.click("#leave");
        await bob.reload();
        await bob.waitForSelector("#session:visible");
        await bob.waitForSelector("#items button");
        assert.deepEqual(errors, []);
        console.log("YouTube advanced in both browsers. Guest pause and reload passed.");
    } finally {
        for (const page of viewers) {
            if (await page.isVisible("#leave").catch(() => false)) await page.click("#leave").catch(() => {});
        }
        await browser.close();
    }
}

main(...process.argv.slice(2)).catch(error => {
    console.error(error.message.slice(0, 400));
    process.exitCode = 1;
});
