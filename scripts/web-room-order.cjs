// Real loopback server and independent browsers. Delay only application
// delivery, so competing edits and the server's revision checks stay live.
const assert = require("node:assert/strict");
const fs = require("node:fs");

exports.check = async ({ url, newPage, video, installEditDelay, until, start, bin, port, errors }) => {
    const buffer = fs.readFileSync(video);
    const files = (...names) => names.map(name => ({ name: name + ".webm", mimeType: "video/webm", buffer }));
    const seek = (page, value) => page.locator("#position").evaluate((slider, value) => {
        slider.value = value;
        slider.dispatchEvent(new Event("change"));
    }, value);
    const command = async (page, text) => {
        await page.fill("#message", "/" + text);
        await page.press("#message", "Enter");
    };
    const hold = page => page.evaluate(() => window.holdEdit());
    const release = page => page.evaluate(() => window.releaseEdit());
    const at = (page, position, paused) => page.waitForFunction(([target, paused]) => {
        const v = document.querySelector("video");
        return v.paused === paused && !v.seeking && Math.abs(v.currentTime - target) < 1.5;
    }, [position, paused]);
    const row = (page, name) => page.locator("#items button[aria-current=true]").filter({ hasText: name }).waitFor();
    async function guest(room, name, prefs = {}, remote = false) {
        const page = await newPage({ viewport: { width: 1450, height: 850 } });
        await installEditDelay(page);
        await page.addInitScript(prefs => localStorage.setItem("sorotte.playback", JSON.stringify(prefs)), prefs);
        page.on("pageerror", error => errors.push(error.message));
        page.sent = [];
        page.received = [];
        page.on("websocket", ws => {
            ws.on("framesent", f => page.sent.push(JSON.parse(f.payload)));
            ws.on("framereceived", f => page.received.push(JSON.parse(f.payload)));
        });
        await page.goto(url + "/#room=" + encodeURIComponent(room));
        await page.fill("#name", name);
        if (remote) await page.check("#remoteOnly");
        await page.click("#connect");
        await page.waitForSelector("#session");
        return page;
    }
    async function open(page, ...names) {
        await page.setInputFiles("#file", files(...names));
        await page.waitForFunction(() => document.querySelector("#position:enabled")?.max > 49
            && document.querySelector("video").readyState >= 2);
    }

    console.log("Queued controls, including stale revisions");
    const host = await guest("Controls", "First");
    await open(host, "One", "Two");
    const peer = await guest("Controls", "Second");
    await row(peer, "One");
    await open(peer, "One", "Two");
    for (const [first, second, target, paused] of [
        ["toggle", 8, 8, false], [15, "toggle", 15, true], [20, 24, 24, true],
        [30, "toggle", 30, false], ["toggle", 35, 35, true],
    ]) {
        const apply = op => op === "toggle" ? host.click("#toggle") : seek(host, op);
        await hold(host);
        const start = host.received.length;
        await apply(first);
        await until("first mutation accepted", () => host.received.slice(start).some(m =>
            m.State?.ignoringOnTheFly?.client && m.State.playstate));
        await apply(second);
        await release(host);
        await Promise.all([host, peer].map(page => at(page, target, paused)));
    }
    await hold(host);
    await seek(host, 10);
    await at(peer, 10, true);
    await seek(peer, 28);
    await until("intervening seek reaches wire", () => host.received.some(m => m.State?.playstate?.position === 28));
    await seek(host, 39);
    await release(host);
    await at(host, 28, true);
    // The first acknowledgement can release a stale follow-up before
    // the peer's already-committed seek reaches the delayed application.
    await at(peer, 28, true);
    assert(!peer.received.some(m => m.State?.playstate?.position === 39), "newer peer authority wins");
    if (host.sent.some(m => m.State?.playstate?.position === 39)) {
        await until("correlated rejection", () => host.received.some(m =>
            m.State?.playstate?.sorotteAcceptedSeek === null && m.State.playstate.position === 28));
    }

    await hold(host);
    await host.setInputFiles("#moreFiles", files("Three"));
    await peer.locator("#items button").nth(2).waitFor();
    const startIndex = host.sent.length;
    await command(host, "delete 1");
    await host.locator("#notice").getByText(/confirm your playlist/).waitFor();
    await release(host);
    await host.waitForSelector("#position:enabled");
    assert(!host.sent.slice(startIndex).some(m => m.Set?.playlistChange || m.Set?.playlistIndex));
    await at(host, 28, true);

    const other = await guest("Other", "Other");
    await open(other, "One");
    await open(host, "Alternate");
    await host.click("#roomsButton");
    await host.fill("#switchName", "Other");
    await host.click("#switchForm button");
    await host.locator("#roomTitle").getByText("Other").waitFor();
    await other.locator("#people").getByText(/First/).first().waitFor();
    await row(host, "One");
    assert(!(await other.innerText("#people")).includes("Alternate.webm"));
    assert(await host.isHidden("#video"));
    await Promise.all([host, peer, other].map(p => p.close()));

    for (const local of [true, false]) {
        const room = local ? "OwnAppend" : "PeerAppend";
        console.log("Append during completion", room);
        const a = await guest(room, "Owner");
        await open(a, "One", "Two");
        const b = await guest(room, "Peer");
        await row(b, "One");
        await seek(a, 48);
        await at(a, 48, true);
        await a.click("#toggle");
        await at(a, 48, false);
        await hold(a);
        await (local ? a : b).setInputFiles("#moreFiles", files("Three"));
        await b.locator("#items button").nth(2).waitFor();
        await a.waitForFunction(() => document.querySelector("video").ended);
        await release(a);
        await Promise.all([a, b].map(p => row(p, "Two")));
        const late = await guest(room, "Late");
        await row(late, "Two");
        const wins = b.received.filter(m => m.Set?.playlistIndex?.index === 1);
        assert.equal(wins.length, 1, "exactly one transition");
        await Promise.all([a, b, late].map(p => p.close()));
    }

    console.log("Personal boundaries and coordinated selection");
    const prefs = { start: "allEligible", buffering: "pauseAnyEligible", timeout: 45 };
    const a = await guest("Policy", "Owner", prefs);
    await open(a, "One", "Two", "Three");
    const b = await guest("Policy", "Guest", { ...prefs, offset: 3 });
    await row(b, "One");
    await open(b, "One", "Two", "Three");
    const remote = await guest("Policy", "Clicker", {}, true);
    async function policy(n) {
        const requests = () => [a, b].flatMap(page => page.sent.map(m => m.Set?.sorottePlaybackBarrierV1));
        await until("coordinated selection " + n, () => requests().filter(r => r?.prepare).length >= n
            && requests().filter(r => r?.bufferingPolicy).length >= n);
        assert.equal(requests().filter(r => r?.prepare).length, n);
        assert.equal(requests().filter(r => r?.bufferingPolicy).length, n);
    }
    await policy(1);
    for (const page of [a, b]) await page.click("#ready");
    await a.waitForFunction(() => !document.querySelector("video").paused);
    await seek(a, 46);
    await b.waitForFunction(() => document.querySelector("video").ended);
    await row(a, "One");
    assert(!b.sent.some(m => m.Set?.playlistIndex));
    await row(a, "Two");
    await policy(2);
    await a.locator("#items button").nth(2).click();
    await row(a, "Three");
    await policy(3);
    await command(a, "select 1");
    await row(a, "One");
    await policy(4);
    await command(remote, "next");
    await row(a, "Two");
    await Promise.all([a, b, remote].map(p => p.close()));

    console.log("Recover from a correlated quota refusal without reconnecting");
    const tcp = await port();
    const server = start(bin("sorotte-server"), ["--ipv4-only", "--interface-ipv4", "127.0.0.1",
        "--port", String(tcp), "--max-persistent-rooms-per-identity", "1",
        "--persistent-room-creation-cooldown-seconds", "0"], { SOROTTE_SERVER_PERSISTENT_ROOMS: "1" });
    await until("quota server", () => server.output?.includes("listening"));
    const gateway = start(bin("sorotte-web"), [], {
        SOROTTE_WEB_LISTEN: "127.0.0.1:0", SOROTTE_WEB_SERVER: "127.0.0.1:" + tcp,
    });
    await until("quota gateway", () => gateway.output?.includes("Sorotte Web at"));
    url = gateway.output.match(/http:\/\/127\.0\.0\.1:\d+/)[0];
    const full = await guest("Full", "First");
    await open(full, "One");
    const empty = await guest("Empty", "Second", { offset: -3 });
    await empty.setInputFiles("#file", files("Two"));
    await empty.locator("#notice").getByText(/saved room limit/).waitFor();
    assert(await empty.isEnabled("#choose"));
    await full.click("#manageList");
    full.once("dialog", dialog => dialog.accept());
    await full.click("#clearList");
    await full.locator("#items button").waitFor({ state: "detached" });
    await open(empty, "Two");
    await empty.click("#toggle");
    await until("unadjusted room start", () => empty.received.some(m => m.State?.playstate?.paused === false));
    await at(empty, 0, true);
    await at(empty, 0, false);
    assert.equal(empty.sent.filter(m => m.Hello).length, 1);
    await Promise.all([full.close(), empty.close()]);
};
