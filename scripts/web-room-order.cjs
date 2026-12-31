// Real loopback server and independent browsers. Delay only application
// delivery, so competing edits and the server's revision checks stay live.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");

const { chooseFiles } = require("./web-sources.cjs");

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
        const failures = [];
        page.on("pageerror", error => {
            failures.push(error.name);
            errors.push(error.message);
        });
        // Only report local asset names. Invites, query strings and remote
        // playback URLs can contain private data.
        const failed = (request, reason) => {
            const asset = new URL(request.url());
            if (asset.origin === new URL(url).origin && /^\/[a-z.-]*$/.test(asset.pathname)) {
                failures.push(asset.pathname + " " + reason);
            }
        };
        page.on("requestfailed", request => failed(request, request.failure()?.errorText));
        page.on("response", response => {
            if (response.status() >= 400) failed(response.request(), response.status());
        });
        page.sent = [];
        page.received = [];
        page.on("websocket", ws => {
            ws.on("framesent", f => page.sent.push(JSON.parse(f.payload)));
            ws.on("framereceived", f => page.received.push(JSON.parse(f.payload)));
        });
        try {
            await page.goto(url + "/#room=" + encodeURIComponent(room));
            await page.fill("#name", name);
            if (remote) await page.check("#remoteOnly");
            await page.click("#connect");
            await page.waitForSelector("#session");
            return page;
        } catch (error) {
            const status = await page.evaluate(() => document.querySelector("#joinError")?.textContent ||
                document.querySelector("#startup:not([hidden])")?.textContent).catch(() => null);
            throw Error("Join failed. " + [status, ...failures].filter(Boolean).join(" · "), { cause: error });
        }
    }
    async function open(page, ...names) {
        await chooseFiles(page, files(...names));
        await page.waitForFunction(() => document.querySelector("#position:enabled")?.max > 49
            && document.querySelector("video").readyState >= 2);
    }

    console.log("Preserve lobby edits during a slow start or reload, and recover missing assets");
    for (const delay of ["folders.js", "player.wasm", "desktop-server"]) {
        const page = await newPage();
        page.on("pageerror", error => errors.push(error.message));
        const invite = url + "/#room=Invited";
        await page.addInitScript(() => localStorage.setItem("sorotte.name", "Previous"));
        const reload = delay !== "folders.js";
        if (reload) {
            await page.goto(invite);
            await page.waitForSelector("#connect:enabled");
            await page.evaluate(() => sessionStorage.setItem("sorotte.session", JSON.stringify({
                room: "Invited", server: document.querySelector("#roomServer").value, name: "Saved", remote: false,
            })));
        }
        let resume;
        const gate = new Promise(resolve => { resume = resolve; });
        await page.route("**/" + delay, async route => { await gate; await route.continue(); }, { times: 1 });
        const blocked = page.waitForRequest("**/" + delay);
        if (reload) await page.reload({ waitUntil: "commit" });
        else await page.goto(invite, { waitUntil: "commit" });
        try {
            await blocked;
            assert(await page.isDisabled("#connect"));
            if (delay === "desktop-server") await page.check("#remoteOnly");
            else await page.fill("#name", "NewName");
            if (!reload) await page.fill("#room", "Chosen");
        } finally { resume(); }
        await page.waitForSelector("#connect:enabled");
        assert(await page.isHidden("#session"));
        assert.equal(await page.inputValue("#name"), delay === "desktop-server" ? "Previous" : "NewName");
        assert.equal(await page.inputValue("#room"), reload ? "Invited" : "Chosen");
        assert.equal(await page.isChecked("#remoteOnly"), delay === "desktop-server");
        await page.click("#connect");
        await page.waitForSelector("#session");
        assert.equal(await page.innerText("#roomTitle"), reload ? "Invited" : "Chosen");
        await page.close();
    }
    for (const asset of ["app.js", "folders.js", "player.wasm", "desktop-server"]) {
        const page = await newPage();
        page.on("pageerror", error => errors.push(error.message));
        await page.route("**/" + asset, route => route.abort(), { times: 1 });
        await page.goto(url + "/#room=Retry");
        await page.waitForSelector("#retryStartup");
        assert.match(await page.innerText("#joinError"), /reload/i);
        assert(await page.isDisabled("#connect"));
        await page.click("#retryStartup");
        await page.waitForSelector("#connect:enabled");
        assert.equal(await page.inputValue("#room"), "Retry");
        assert(await page.isHidden("#retryStartup"));
        assert(await page.isHidden("#joinError"));
        await page.close();
    }

    // Reload the same invitation twice with failed imports. Only the
    // latest retry may restore a draft. A new visit has its own defaults.
    {
        const page = await newPage();
        await page.goto(url + "/#room=Previous");
        await page.fill("#name", "Original");
        await page.click("#connect");
        await page.waitForSelector("#session");
        await page.route("**/folders.js", route => route.abort(), { times: 2 });
        await page.reload();
        for (const [name, room] of [["Changed", "Chosen"], ["", ""]]) {
            await page.waitForSelector("#retryStartup");
            await page.fill("#name", name);
            await page.fill("#room", room);
            await page.check("#remoteOnly");
            await Promise.all([page.waitForEvent("domcontentloaded"), page.click("#retryStartup")]);
            assert.equal(await page.inputValue("#name"), name);
            assert.equal(await page.inputValue("#room"), room);
            assert(await page.isChecked("#remoteOnly"));
            assert(await page.isHidden("#session"));
        }
        await page.waitForSelector("#connect:enabled");
        assert(await page.evaluate(() => !history.state?.lobbyRetry));
        await page.fill("#name", "Final");
        await page.fill("#room", "New");
        await page.click("#connect");
        await page.waitForSelector("#session");
        assert.equal(await page.innerText("#roomTitle"), "New");
        await page.reload();
        await page.waitForSelector("#session");
        assert.equal(await page.innerText("#roomTitle"), "New");
        await page.close();
    }

    console.log("Losing the Plex browser module cannot stop local playback");
    for (const transient of [false, true]) {
        const page = await newPage();
        page.on("pageerror", error => errors.push(error.message));
        let requests = 0;
        await page.route(url => url.pathname === "/plex.js", route => {
            requests++;
            return transient && requests > 1 ? route.continue() : route.abort();
        });
        await page.goto(url + "/#room=LocalOnly");
        await page.waitForSelector("#connect:enabled, #retryStartup:visible");
        assert(await page.isEnabled("#connect"), "local join blocked: " + await page.innerText("#joinError"));
        assert.equal(requests, 2, "retry a failed import once");
        await page.click("#manageSources");
        assert.equal(await page.isDisabled("#configurePlex"), !transient);
        if (!transient) assert.match(await page.innerText("#serverInfo"), /reload/i);
        await page.click("#closeSources");
        const host = transient ? null : await guest("LocalOnly", "Publisher");
        if (host) await open(host, "Local");
        await page.click("#connect");
        await page.waitForSelector("#session");
        if (host) {
            await page.waitForSelector("#retryMatch");
            assert.doesNotMatch(await page.innerText("#sourceHint"), /connect Plex/i);
        }
        await open(page, "Local");
        await page.click("#toggle:enabled");
        await page.waitForFunction(() => document.querySelector("video").currentTime > 0);
        assert.equal(await page.isVisible("#addPlex"), transient,
            "room controls must respect Plex module availability");
        await host?.close();
        await page.close();
    }
    console.log("An older editor cannot switch the active row or overwrite another addition");
    {
        const host = await guest("Edit base", "Host");
        await open(host, "One", "Two", "Spare");
        const editor = await guest("Edit base", "Editor");
        await row(editor, "One");
        await hold(editor);
        await host.locator("#items button").nth(1).click();
        await row(host, "Two");
        await host.waitForSelector("#toggle:enabled");
        await command(host, "seek 19");
        await at(host, 19, true);
        await editor.click("#manageList");
        await editor.getByRole("button", { name: "Remove Spare.webm" }).click();
        await until("stale edit refused", () => editor.received.some(m =>
            m.Set?.playlistChange?.sorottePlaylistRejected === "stale"));
        await release(editor);
        await editor.locator("#editMessage").filter({ hasText: /selection changed/ }).waitFor();
        await editor.keyboard.press("Escape");
        await row(editor, "Two");
        await row(host, "Two");
        await at(host, 19, true);
        assert.equal(await host.locator("#items button").count(), 3);
        await hold(editor);
        await host.setInputFiles("#moreFiles", files("Three"));
        await host.locator("#items button").nth(3).waitFor();
        // The delayed editor adds an overlapping batch. Only Four is new.
        await editor.setInputFiles("#moreFiles", files("Three", "Four"));
        await host.locator("#items button").nth(4).waitFor();
        await release(editor);
        await editor.locator("#items button").nth(4).waitFor();
        for (const page of [host, editor]) {
            assert.deepEqual((await page.locator("#items button").allTextContents()).slice(3),
                ["4. Three.webm", "5. Four.webm"]);
            await row(page, "Two");
        }
        await at(host, 19, true);

        // Undo the accepted suffix, even after another selection wins a
        // race against an earlier Undo request.
        await editor.click("#manageList");
        await hold(editor);
        await host.locator("#items button").nth(0).click();
        await row(host, "One");
        const start = editor.received.length;
        await editor.click("#undoList");
        await until("Undo rejected", () => editor.received.slice(start).some(m =>
            m.Set?.playlistChange?.sorottePlaylistRejected === "stale"));
        await release(editor);
        await editor.locator("#editMessage").filter({ hasText: /try again/ }).waitFor();
        await editor.click("#undoList:enabled");
        await host.locator("#items button").nth(4).waitFor({ state: "detached" });
        assert.equal(await host.locator("#items button").count(), 4);
        await row(host, "One");

        // An OS picker can stay open while the selection leaves and returns.
        // The positional import must not follow that change silently.
        await editor.check("#insertNext");
        const [picker] = await Promise.all([editor.waitForEvent("filechooser"), editor.click("#importList")]);
        for (const [index, name] of [[1, "Two"], [0, "One"]]) {
            await host.locator("#items button").nth(index).click();
            await row(editor, name);
        }
        const before = editor.sent.length;
        await picker.setFiles({ name: "next.txt", mimeType: "text/plain", buffer: Buffer.from("Late.webm") });
        await editor.locator("#editMessage").filter({ hasText: /selection changed/ }).waitFor();
        assert(!editor.sent.slice(before).some(m => m.Set?.playlistChange));
        await Promise.all([host.close(), editor.close()]);
    }

    console.log("Rejected seeks cannot manufacture or replace the last accepted Undo");
    {
        const first = await guest("Undo", "Host");
        await open(first, "One");
        const second = await guest("Undo", "Viewer");
        await row(second, "One");
        await open(second, "One");
        const both = value => Promise.all([first, second].map(p => at(p, value, true)));
        await command(first, "seek 11");
        await both(11);
        for (const previous of [false, true]) {
            if (previous) {
                await command(second, "seek 22");
                await both(22);
            }
            await hold(second);
            const before = second.received.length;
            if (previous) {
                await first.setInputFiles("#moreFiles", files("Two"));
                await until("append received", () => second.received.slice(before).some(m =>
                    m.Set?.playlistChange?.files?.length === 2));
            } else {
                await command(first, "seek 35");
                await at(first, 35, true);
            }
            await command(second, "seek 41");
            await until("explicit rejection", () => second.received.slice(before).some(m =>
                m.State?.playstate?.sorotteAcceptedSeek === null));
            await release(second);
            await second.locator("#notice").filter({ hasText: /room changed.*try again/i }).waitFor();
            assert.doesNotMatch(await first.innerText("#notice"), /room changed/i);
            await both(previous ? 22 : 35);
            const start = second.sent.length;
            await second.click("#undoSeek");
            if (!previous) {
                await second.locator("#notice").filter({ hasText: "no seek to undo" }).waitFor();
                assert(!second.sent.slice(start).some(m => m.State?.playstate?.doSeek));
            }
            await both(35);
        }
        await Promise.all([first.close(), second.close()]);
    }

    console.log("Queued controls, including stale revisions");
    const host = await guest("Controls", "First");
    await open(host, "One", "Two");
    const peer = await guest("Controls", "Second");
    await row(peer, "One");
    assert(await peer.isDisabled("#undoList"), "joining cannot undo the initial snapshot");
    await command(peer, "undoplaylist");
    assert(!peer.sent.some(m => m.Set?.playlistChange));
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
    assert(await peer.isEnabled("#undoList"), "a later edit has a real predecessor");
    assert(!host.sent.slice(startIndex).some(m => m.Set?.playlistChange || m.Set?.playlistIndex));
    await at(host, 28, true);

    console.log("Queued intent and stale file chooser");
    await hold(host);
    await seek(host, 18);
    await at(peer, 18, true);
    await host.click("#ahead");
    await peer.setInputFiles("#moreFiles", files("Four"));
    await until("unrelated append", () => host.received.some(m => m.Set?.playlistChange?.files?.length === 4));
    await release(host);
    await at(peer, 28, true);
    await at(host, 28, true);
    // Deliver the deletion, but hold every subsequent frame. A user
    // seeking on the updated list must already have its clock revision.
    await host.evaluate(() => window.holdAfterPlaylist());
    const beforeDelete = host.received.length;
    await command(peer, "delete 4");
    await host.locator("#items button").nth(3).waitFor({ state: "detached" });
    await seek(host, 12);
    await until("seek after remote delete", () => host.received.slice(beforeDelete).some(m =>
        m.State?.playstate?.sorotteAcceptedSeek === 12));
    await release(host);
    await at(host, 12, true);
    for (const skip of [() => host.click("#ahead"), () => command(host, "seek +10")]) {
        await hold(host);
        await skip();
        await at(peer, 22, true);
        await skip();
        await release(host);
        await at(peer, 32, true);
        await seek(peer, 12);
        await at(host, 12, true);
    }
    await hold(host);
    await seek(host, 33);
    await at(peer, 33, true);
    await command(host, "undo");
    assert.doesNotMatch(await host.innerText("#notice"), /unavailable|available right now|no seek/i);
    await host.click("#ahead");
    await release(host);
    await at(peer, 22, true);
    await seek(peer, 12);
    await at(host, 12, true);
    await hold(host);
    await command(host, "play");
    await at(peer, 12, false);
    await command(host, "pause");
    await release(host);
    await peer.waitForFunction(() => document.querySelector("video").paused);
    const dial = await guest("Controls", "Dial", {}, true);
    await dial.waitForSelector("#position:visible:enabled");
    const slider = dial.locator("#position");
    await slider.scrollIntoViewIfNeeded();
    const box = await slider.boundingBox();
    const move = ratio => dial.mouse.move(box.x + box.width * ratio, box.y + box.height / 2);
    await move(0.2);
    await dial.mouse.down();
    await move(0.7);
    assert(Number(await slider.inputValue()) > 25);
    const [picker] = await Promise.all([host.waitForEvent("filechooser"), host.click("#replace")]);
    await command(peer, "next");
    await row(host, "Two");
    await row(dial, "Two");
    await dial.waitForSelector("#position:visible:enabled");
    await move(0.5);
    await dial.mouse.up();
    // Check that a fresh gesture can seek and that the old one never sent.
    await command(dial, "seek 0");
    await until("fresh control", () => dial.sent.some(m => m.State?.playstate?.doSeek));
    assert.deepEqual(dial.sent.filter(m => m.State?.playstate?.doSeek).map(m => m.State.playstate.position), [0]);
    await dial.close();
    await picker.setFiles(files("Wrong episode"));
    await host.locator("#notice").getByText(/selection changed/).waitFor();
    assert(!host.sent.some(m => m.Set?.file?.name === "Wrong episode.webm"));

    await host.waitForSelector("#addSubtitle:visible");
    const [captions] = await Promise.all([host.waitForEvent("filechooser"), host.click("#addSubtitle")]);
    await hold(host);
    await host.locator("#items button").first().click();
    await row(peer, "One");
    assert(await host.locator("#items button").last().isDisabled());
    const firstPick = host.sent.length;
    await command(host, "select 3");
    assert.match(await host.innerText("#notice"), /confirm your playlist/);
    assert(!host.sent.slice(firstPick).some(m => m.Set?.playlistIndex));
    await release(host);
    await row(host, "One");
    await host.waitForSelector("#toggle:enabled");
    await captions.setFiles({ name: "Two.srt", mimeType: "text/plain",
        buffer: Buffer.from("1\n00:00:00,000 --> 00:00:04,000\nWrong episode\n") });
    assert.equal(await host.inputValue("#subtitleTrack"), "");
    assert.equal(await host.locator("#subtitleTrack option").count(), 1);

    const other = await guest("Other", "Other");
    await open(other, "One");
    await open(host, "Alternate");
    await host.click("#roomsButton");
    await host.fill("#switchName", "Other");
    await hold(host);
    await host.click("#switchForm button");
    assert(await host.isDisabled("#manageList"));
    assert(await host.isDisabled("#message"));
    assert(await host.isDisabled("#toggle"));
    const moved = host.sent.findIndex(m => m.Set?.room?.name === "Other");
    assert(moved >= 0);
    await release(host);
    await host.locator("#roomTitle").getByText("Other").waitFor();
    await other.locator("#people").getByText(/First/).first().waitFor();
    await row(host, "One");
    assert(!(await other.innerText("#people")).includes("Alternate.webm"));
    await host.waitForSelector("#manageList:enabled");
    assert(await host.isHidden("#video"));
    assert(!host.sent.slice(moved + 1).some(m => m.State?.playstate || m.Set?.playlistChange || m.Set?.playlistIndex));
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

    for (const mutation of ["delete 2", "seek 15", "pause"]) {
        console.log("Superseded completion", mutation);
        const room = "Race " + mutation;
        const a = await guest(room, "Owner");
        await open(a, "One", "Two", "Three");
        const r = await guest(room, "Remote", {}, true);
        await r.waitForSelector("#toggle:enabled");
        await seek(a, 48);
        await at(a, 48, true);
        await a.click("#toggle");
        await at(a, 48, false);
        // The owner's video can start before Play reaches the remote. A
        // still-paused remote treats /pause as a no-op.
        await r.locator("#toggle:enabled").filter({ hasText: "Pause" }).waitFor();
        await hold(a);
        const completed = () => a.sent.some(m => m.Set?.playlistIndex?.sorottePlaylistCompletion);
        await command(r, mutation);
        if (mutation === "delete 2") {
            await r.locator("#items button").nth(2).waitFor({ state: "detached" });
        } else {
            await until("room accepted " + mutation, () => r.received.some(m => {
                const clock = m.State?.playstate;
                return clock?.sorotteAcceptedTransportBase &&
                    (mutation === "pause" ? clock.paused : clock.sorotteAcceptedSeek === 15);
            }));
        }
        assert(!completed(), "competing edit must precede the old end");
        await until("player sent the old end", completed);
        await release(a);
        const next = mutation === "delete 2" ? "Three" : "One";
        if (mutation === "pause") await at(a, 48, true);
        if (mutation === "seek 15") {
            // The accepted room clock kept running while this player finished.
            await a.waitForFunction(() => {
                const video = document.querySelector("video");
                return !video.paused && video.currentTime >= 15 && video.currentTime < 25;
            });
        }
        await row(a, next);
        const late = await guest(room, "Late");
        await row(late, next);
        await Promise.all([a, r, late].map(p => p.close()));
    }

    console.log("An ended alternate cannot rewind Pause, Play or room-time seeks");
    const longPlayer = await guest("Alternate", "Owner");
    await open(longPlayer, "One");
    const alternate = await guest("Alternate", "Viewer");
    await row(alternate, "One");
    const trailer = path.join(path.dirname(video), "Trailer.webm");
    require("node:child_process").execFileSync(process.env.FFMPEG || "ffmpeg",
        ["-loglevel", "error", "-i", video, "-t", "8", "-c", "copy", trailer], { windowsHide: true });
    await chooseFiles(alternate, trailer);
    await alternate.waitForSelector("#toggle:enabled");
    await seek(longPlayer, 7);
    await at(longPlayer, 7, true);
    await longPlayer.click("#toggle");
    await alternate.waitForFunction(() => document.querySelector("video").ended);
    await alternate.locator("#toggle").filter({ hasText: "Pause" }).waitFor();
    await alternate.click("#toggle");
    await at(longPlayer, 8, true);
    await command(alternate, "seek 18");
    await at(longPlayer, 18, true);
    await alternate.click("#ahead");
    await at(longPlayer, 28, true);
    await alternate.click("#toggle");
    await at(longPlayer, 28, false);
    await Promise.all([longPlayer.close(), alternate.close()]);

    async function waitForRemoteEnd(phone, since = 0) {
        await until("confirmed final pause on the remote", () => phone.received.slice(since).some(m =>
            m.State?.playstate?.sorottePlaylistEnded && m.State.playstate.position === 50 && m.State.playstate.paused));
        // The socket observer runs before the page applies the new transport revision.
        await phone.locator("#toggle:enabled").filter({ hasText: "Play" }).waitFor();
    }

    console.log("Skipping to the final frame and replaying from a remote");
    for (const playing of [true, false]) {
        const room = playing ? "PlayingLast" : "PausedLast";
        const owner = await guest(room, "Player");
        await open(owner, "One");
        const phone = await guest(room, "Remote", {}, true);
        await phone.waitForSelector("#toggle:enabled");
        await command(owner, "seek 45");
        await at(owner, 45, true);
        if (playing) {
            await owner.click("#toggle");
            await at(owner, 45, false);
        }
        await owner.click("#ahead");
        if (!playing) {
            await until("paused seek reached the end", () => phone.received.some(m =>
                m.State?.playstate?.position === 50 && m.State.playstate.paused));
            await owner.click("#toggle");
        }
        await waitForRemoteEnd(phone);
        assert(owner.sent.some(m => m.State?.sorotteReadinessV2?.technical?.reason === "endOfFile"));
        await phone.click("#ahead");
        await phone.click("#toggle");
        await at(owner, 0, false);
        assert(phone.sent.some(m => m.State?.playstate?.doSeek && m.State.playstate.position === 0 &&
            !m.State.playstate.paused), "skipping again at the end preserves replay");
        await Promise.all([owner.close(), phone.close()]);
    }

    console.log("A held first frame reports a connected pause while room time advances");
    {
        const viewer = await guest("Hold", "Viewer", { offset: -12 });
        await open(viewer, "One");
        const phone = await guest("Hold", "Phone", {}, true);
        const phase = phone.locator("#people li").filter({ hasText: "Viewer" }).locator(".phase");
        await row(phone, "One");
        await phone.waitForSelector("#toggle:enabled");
        await command(phone, "seek 24");
        await until("room seek accepted", () => phone.received.some(m => m.State?.playstate?.position === 24));
        await at(viewer, 12, true);
        await phone.click("#toggle");
        await until("viewer playing", async () => await phase.innerText() === "Playing");
        const mark = viewer.sent.length;
        await command(phone, "seek 0");
        await at(viewer, 0, true);
        await until("connected offset hold", async () => {
            const report = viewer.sent.slice(mark).map(m => m.State?.sorotteParticipantStatusV1?.report).filter(Boolean).at(-1);
            return report?.playerConnection === "connected" && report.phase === "readyPaused" &&
                await phase.innerText() === "Paused";
        });
        assert.equal(await viewer.innerText("#status"), "Waiting for offset");
        await until("room keeps advancing", () => phone.received.some(m => {
            const clock = m.State?.playstate;
            return clock?.paused === false && clock.position > 1 && clock.position < 10;
        }));
        await command(phone, "seek 38");
        await at(viewer, 26, false);
        await until("viewer resumed", async () => await phase.innerText() === "Playing");
        await Promise.all([viewer.close(), phone.close()]);
    }

    console.log("Personal boundaries and coordinated selection");
    const prefs = { start: "allEligible", buffering: "pauseAnyEligible", timeout: 45 };
    async function openPreparing(page) {
        await chooseFiles(page, files("One", "Two", "Three"));
        await page.waitForFunction(() => document.querySelector("#position:disabled")?.max > 49
            && document.querySelector("video").readyState >= 2 && document.querySelector("#ready:enabled"));
        await page.locator("#toggle:enabled").filter({ hasText: "I’m ready" }).waitFor();
    }
    const a = await guest("Policy", "Owner", prefs);
    await openPreparing(a);
    const b = await guest("Policy", "Guest", { ...prefs, offset: 3 });
    await row(b, "One");
    await openPreparing(b);
    const remote = await guest("Policy", "Clicker", {}, true);
    async function policy(n) {
        const requests = () => [a, b].flatMap(page => page.sent.map(m => m.Set?.sorottePlaybackBarrierV1));
        await until("coordinated selection " + n, () => requests().filter(r => r?.prepare).length >= n
            && requests().filter(r => r?.bufferingPolicy).length >= n);
        assert.equal(requests().filter(r => r?.prepare).length, n);
        assert.equal(requests().filter(r => r?.bufferingPolicy).length, n);
    }
    await policy(1);
    await remote.getByText("Waiting for viewers", { exact: true }).waitFor();
    assert(await remote.isDisabled("#toggle"));
    const mark = a.sent.length;
    await a.click("#toggle");
    await a.locator("#toggle:disabled").filter({ hasText: "Waiting…" }).waitFor();
    assert.equal(await a.getAttribute("#ready", "aria-pressed"), "true");
    assert(!a.sent.slice(mark).some(m => m.State?.playstate?.paused === false));
    await b.click("#ready");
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
    await policy(5);
    await command(a, "delete 2");
    await row(a, "Three");
    await policy(6);
    await Promise.all([a, b, remote].map(p => p.close()));

    console.log("Rejoining and attaching a late copy cannot restart a live room");
    const original = await guest("AlreadyPlaying", "First");
    await open(original, "One", "Two");
    const follower = await guest("AlreadyPlaying", "Second");
    await row(follower, "One");
    await open(follower, "One", "Two");
    await seek(original, 25);
    await at(follower, 25, true);
    await original.click("#toggle");
    await at(follower, 25, false);
    await original.close();
    await follower.locator("#people").getByText(/First/).waitFor({ state: "detached" });
    const returning = await guest("AlreadyPlaying", "First", prefs);
    await row(returning, "One");
    await open(returning, "One");
    await returning.waitForFunction(() => document.querySelector("video").currentTime >= 25);
    await command(returning, "next");
    await row(follower, "Two");
    await row(returning, "Two");
    await follower.waitForSelector("#toggle:enabled");
    await follower.click("#toggle");
    await at(follower, 0, false);
    await seek(follower, 16);
    await at(follower, 16, false);
    await until("new clock at the late player", () =>
        returning.received.some(m => m.State?.playstate?.position >= 16 && m.State.playstate.setBy === "Second"));
    await open(returning, "Two");
    await returning.waitForFunction(() => document.querySelector("video").currentTime >= 16);
    assert(!returning.sent.some(m => m.Set?.sorottePlaybackBarrierV1?.prepare || m.Set?.sorottePlaybackBarrierV1?.bufferingPolicy));
    await Promise.all([returning, follower].map(page => page.close()));

    console.log("A terminal pause retries only after an unrelated edit, and a late remote can replay");
    const final = await guest("LastRow", "Player");
    await open(final, "One", "Two");
    await command(final, "next");
    await row(final, "Two");
    await final.waitForSelector("#position:enabled");
    const editor = await guest("LastRow", "Editor");
    await row(editor, "Two");
    await final.setInputFiles("#subtitleFile", { name: "Two.srt", mimeType: "text/plain",
        buffer: Buffer.from("1\n00:00:00,000 --> 00:00:05,000\nTwo\n") });
    await final.waitForFunction(() => document.querySelector("#subtitleTrack").value === "1");
    await seek(final, 47);
    await at(final, 47, true);
    await final.click("#toggle");
    await at(final, 47, false);
    await hold(final);
    await command(editor, "delete 1");
    await editor.locator("#items button").nth(1).waitFor({ state: "detached" });
    const endings = () => final.sent.filter(m => m.State?.playstate?.sorottePlaylistCompletion);
    await until("conditional terminal pause", () => endings().length === 1);
    await release(final);
    await until("retried terminal pause", () => editor.received.some(m => m.State?.playstate?.sorottePlaylistEnded));
    assert.deepEqual(endings().map(m => m.State.playstate.sorottePlaylistCompletion.index), [1, 0]);
    const phone = await guest("LastRow", "Late", { loopOne: true }, true);
    await phone.waitForSelector("#toggle:enabled");
    await phone.click("#toggle");
    await at(final, 0, false);
    await final.waitForFunction(() => document.querySelector("#subtitleTrack").value === "1"
        && [...document.querySelector("video").textTracks].some(t => t.mode === "showing" && t.cues?.[0]?.text === "Two"));
    await final.selectOption("#subtitleTrack", "");
    await phone.locator("#toggle:enabled").filter({ hasText: "Pause" }).waitFor();
    const replay = phone.received.length;
    // Force the player to see the terminal pause first. A seek from a remote
    // still on the playing revision would correctly be rejected as stale.
    await hold(phone);
    await seek(phone, 48);
    await until("second end", () => endings().length === 3);
    await final.waitForFunction(() => document.querySelector("#toggle").textContent === "Play");
    await release(phone);
    await waitForRemoteEnd(phone, replay);
    // Hold only the sender's replies. Both Undo and a forward gesture
    // can restore the endpoint, but only after the rewind is admitted.
    for (const button of ["#undoSeek", "#ahead"]) {
        if (button === "#ahead") {
            await command(phone, "seek 48");
            await at(final, 48, true);
            const since = phone.received.length;
            await final.click("#toggle");
            await waitForRemoteEnd(phone, since);
        }
        await hold(phone);
        const start = phone.sent.length;
        const seeks = () => phone.sent.slice(start).map(m => m.State?.playstate).filter(p => p?.doSeek);
        await phone.click("#back");
        await phone.click(button);
        await at(final, 40, true);
        assert.deepEqual(seeks().map(p => p.position), [40]);
        await release(phone);
        await at(final, 50, true);
        const [rewind, restore] = seeks();
        assert.deepEqual(seeks().map(p => p.position), [40, 50]);
        assert.equal(restore.sorotteTransportRevision, rewind.sorotteTransportRevision + 1);
    }
    await command(phone, "seek 12");
    await at(final, 12, true);
    assert.equal(await final.inputValue("#subtitleTrack"), "");
    assert.equal(await final.locator("#subtitleTrack option").count(), 2);
    assert(phone.sent.some(m => m.State?.playstate?.doSeek && m.State.playstate.position === 0 && !m.State.playstate.paused));
    await command(phone, "next");
    await at(final, 0, true);
    await final.waitForSelector("#position:enabled");
    assert.equal(await final.inputValue("#subtitleTrack"), "");
    assert.equal(await final.locator("#subtitleTrack option").count(), 2);
    await Promise.all([final, editor, phone].map(page => page.close()));

    console.log("Remote decision clears the prompt without starting either player");
    const owner = await guest("Decision", "Owner", {
        start: "allEligible", timeout: 2, timeoutAction: "askController", initialReady: true,
    });
    const viewer = await guest("Decision", "Viewer");
    const controller = await guest("Decision", "Remote", {}, true);
    await open(owner, "One");
    await open(viewer, "One");
    const decision = [owner, viewer, controller];
    await Promise.all(decision.map(p => p.locator("#gate").filter({ hasText: /decision/ }).waitFor()));
    await controller.click("#stayPaused");
    await Promise.all(decision.map(p => p.waitForFunction(() => !document.querySelector("#gate").textContent
        && document.querySelector("#stayPaused").hidden)));
    await Promise.all([owner, viewer].map(p => at(p, 0, true)));
    assert(!controller.received.some(m => m.State?.playstate?.paused === false));
    await Promise.all(decision.map(p => p.close()));

    console.log("Recover from a correlated quota refusal without reconnecting");
    const tcp = await port();
    const server = start(bin("sorotte-server"), ["--ipv4-only", "--interface-ipv4", "127.0.0.1",
        "--port", String(tcp), "--disable-ready", "--disable-chat", "--max-persistent-rooms-per-identity", "1",
        "--persistent-room-creation-cooldown-seconds", "0"], { SOROTTE_SERVER_PERSISTENT_ROOMS: "1" });
    await until("quota server", () => server.output?.includes("listening"));
    const gateway = start(bin("sorotte-web"), [], {
        SOROTTE_WEB_LISTEN: "127.0.0.1:0", SOROTTE_WEB_SERVER: "127.0.0.1:" + tcp,
    });
    await until("quota gateway", () => gateway.output?.includes("Sorotte Web at"));
    url = gateway.output.match(/http:\/\/127\.0\.0\.1:\d+/)[0];
    const full = await guest("Full", "First");
    assert.equal(full.received.find(m => m.Hello).Hello.features.chat, false);
    assert(await full.isEnabled("#message"), "the command input still works when chat is disabled");
    for (const draft of ["hello", "//hello", "/chat hello", "/ch hello"]) {
        await full.fill("#message", draft);
        await full.press("#message", "Enter");
        assert.equal(await full.inputValue("#message"), draft);
        assert.match(await full.innerText("#notice"), /chat is disabled/i);
    }
    await command(full, "help");
    await full.getByText("Commands · only you").waitFor();
    assert(!full.sent.some(m => m.Chat));
    await open(full, "One", "Two", "Three");
    const observer = await guest("Full", "Observer");
    await observer.locator("#items button").nth(2).waitFor();
    await full.waitForSelector("#manageList:enabled");
    await hold(full);
    const before = full.sent.length;
    await command(full, "delete 3");
    await observer.locator("#items button").nth(2).waitFor({ state: "detached" });
    assert(await full.isDisabled("#addFiles"));
    await command(full, "delete 2");
    assert.match(await full.innerText("#notice"), /confirm your playlist/);
    const edits = full.sent.slice(before).map(m => m.Set?.playlistChange).filter(Boolean);
    assert.equal(edits.length, 1);
    assert(edits[0].sorottePlaylistEditId);
    await release(full);
    await full.waitForSelector("#manageList:enabled");
    await command(full, "delete 2");
    await observer.locator("#items button").nth(1).waitFor({ state: "detached" });
    assert.deepEqual(await observer.locator("#items button").allTextContents(), ["1. One.webm"]);
    await observer.close();
    const empty = await guest("Empty", "Second", { offset: -3 });
    await chooseFiles(empty, files("Two"));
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
