// Real Sorotte server, two independent browser contexts, and the CLI attached to mpv.
// All client settings are synthetic. Only explicit live cases play public media.
const webRequire = require("node:module").createRequire(require.resolve("../crates/sorotte-web/package.json"));
const { chromium } = webRequire("playwright");
const { youtubeFixture } = require("./web-youtube.cjs");
const { dropFixture, dropFolder, plexLoginFixture } = require("./web-sources.cjs");
const { spawn, execFileSync } = require("node:child_process");
const { once } = require("node:events");
const { createInterface } = require("node:readline");
const { setTimeout: sleep } = require("node:timers/promises");
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const net = require("node:net");

const scenario = process.argv[2] || "all";
const live = ["live-browser", "live-mpv", "live-stock"].includes(scenario);
const runs = name => scenario === name || scenario === "all";
const root = path.resolve(__dirname, "..");
const build = process.env.WEB_TEST_BUILD || path.join(root, "target", "debug");
const bin = name => path.join(build, name + (process.platform === "win32" ? ".exe" : ""));
const output = process.env.WEB_TEST_OUTPUT || fs.mkdtempSync(path.join(root, "target", "web-smoke-"));
const video = path.join(output, "test.webm");
const mkv = path.join(output, "stereo.mkv");
const ac3 = path.join(output, "ac3.mkv");
const children = [];
let browser, ipc, persistent, profile;
let stage = "startup";
const mark = name => { stage = name; console.log("Running", name); };
const errors = [];
let room;

function start(command, args, overrides = {}) {
    const env = Object.fromEntries(Object.entries(process.env).filter(([key]) => !key.startsWith("SOROTTE_")));
    if (process.env.WEB_TEST_BUILD && command === bin("sorotte-web")) {
        env.SOROTTE_WEB_WASM = path.join(build, "player.wasm");
    }
    const child = spawn(command, args, { cwd: output, env: { ...env, ...overrides }, windowsHide: true });
    children.push(child);
    child.on("error", error => errors.push(error.message));
    for (const stream of [child.stdout, child.stderr]) {
        stream.on("data", bytes => {
            child.output = ((child.output || "") + bytes.toString()).slice(-2000);
        });
    }
    return child;
}

async function until(label, check, ms = 9000) {
    const end = Date.now() + ms;
    while (Date.now() < end) {
        if (await check()) return;
        await sleep(100);
    }
    throw Error("Timed out waiting for " + label);
}

async function port() {
    const socket = net.createServer();
    socket.listen(0, "127.0.0.1");
    await once(socket, "listening");
    const number = socket.address().port;
    socket.close();
    await once(socket, "close");
    return number;
}

async function mpv(endpoint, external = false) {
    // Serve the generated test clip in place of the fixture's external URLs.
    const hook = path.join(output, "youtube-fixture.lua");
    fs.writeFileSync(hook, `local attempts, first_opens = 0, 0
    mp.add_hook("on_load", 5, function()
        local url = mp.get_property("path", "")
        if string.find(url, "Fixture", 1, true) then
            -- Network playback uses cache observations during seek preparation.
            mp.set_property("file-local-options/cache", "yes")
            if string.find(url, "FixtureOne1", 1, true) then
                first_opens = first_opens + 1
                mp.set_property_number("user-data/sorotte-test-first-opens", first_opens)
                if first_opens == 1 then
                    -- Fail before file-loaded, while the default mpv window is still blank.
                    mp.set_property("stream-open-filename", "missing.webm")
                    return
                end
            end
            if string.find(url, "FixtureTwo2", 1, true) then
                attempts = attempts + 1
                mp.set_property_number("user-data/sorotte-test-attempts", attempts)
                if attempts == 1 then
                    -- Model a track that becomes unavailable after file-loaded.
                    mp.set_property("stream-open-filename", "edl://!no_clip;!delay_open,media_type=video,codec=vp9,w=640,h=360,fps=30;missing.webm,length=50")
                    return
                end
            end
            mp.set_property("stream-open-filename", "test.webm")
        end
    end)`);
    start(process.env.MPV || "mpv", ["--no-config", "--idle=yes", "--vo=null", "--ao=null", "--pause",
        "--keep-open=always", "--input-ipc-server=" + endpoint,
        ...(external && process.env.WEB_TEST_YTDLP ?
            ["--script-opts-append=ytdl_hook-ytdl_path=" + process.env.WEB_TEST_YTDLP] : []),
        ...(external ? ["--ytdl=yes", "--cache-pause-initial=yes", "--ytdl-raw-options=ignore-config=",
            "--ytdl-format=bestvideo*[height<=720]+bestaudio/best[height<=720]"] :
            ["--no-ytdl", "--script=" + hook])]);
    const connection = await require("./web-mpv-ipc.cjs").connectMpv(endpoint, until);
    ipc = connection.ipc;
    return connection.command;
}

// Page-specific Plex and YouTube fixtures intercept requests before this guard.
async function guard(context) {
    context.setDefaultTimeout(live ? 25000 : 9000);
    if (live) return;
    await context.route("**/*", route => {
        const { hostname } = new URL(route.request().url());
        if (["127.0.0.1", "sorotte-player.localhost"].includes(hostname)) return route.continue();
        errors.push("Unexpected external request to " + hostname);
        return route.abort();
    });
}

async function newPage(options = {}) {
    const page = await browser.newPage({ serviceWorkers: "block", ...options });
    await guard(page.context());
    return page;
}

async function viewer(url, name, width, roomName = "Screening", record) {
    const page = await newPage({ viewport: { width, height: 850 } });
    page.setDefaultTimeout(6000);
    page.on("pageerror", error => errors.push(error.message));
    page.on("console", message => {
        if (message.type() === "error" && !message.location().url.endsWith("/favicon.ico")) {
            errors.push(message.text().slice(0, 160));
        }
    });
    if (name === "Alice") page.on("websocket", ws => {
        room = null;
        if (record) ws.on("framesent", ({ payload }) => {
            const state = JSON.parse(payload).State?.playstate;
            if (state) record("browser request", state);
        });
        ws.on("framereceived", ({ payload }) => {
            const state = JSON.parse(payload).State?.playstate;
            if (state) {
                room = { ...state, received: performance.now() };
                record?.("room", state);
            }
        });
    });
    await page.goto(url);
    if (name === "Alice") {
        // Wait for the join screen to paint before asking headless Chromium
        // for its first screenshot. Navigation can finish before a frame exists.
        await page.locator("#room").waitFor();
        await page.evaluate(() => new Promise(resolve =>
            requestAnimationFrame(() => requestAnimationFrame(() => resolve()))));
        await page.screenshot({ path: path.join(output, "join.png") });
        await page.fill("#room", roomName);
    }
    assert.equal(await page.inputValue("#room"), roomName);
    await page.fill("#name", name);
    await page.click("#connect");
    await page.waitForSelector("#session");
    // The late joiner has not picked any files. The server must already have
    // the first viewer's playlist and selection, independent of the roster.
    if (name === "Bob") {
        await page.waitForSelector('#items button[aria-current="true"]');
        assert.deepEqual(await page.locator("#items button").allTextContents(), ["1. test.webm"]);
        assert(await page.locator("#video").isHidden());
    }
    await page.screenshot({ path: path.join(output, roomName + name + ".png"), fullPage: true });
    assert(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
    await page.setInputFiles("#file", video);
    await page.waitForSelector("#toggle:enabled");
    await page.click("#ready");
    await page.waitForSelector('#ready[aria-pressed="true"]');
    return page;
}

async function mobileFixture(url) {
    const phone = await newPage({ viewport: { width: 390, height: 844 }, hasTouch: true, isMobile: true });
    await disconnectable(phone);
    const host = await newPage();
    const sent = [];
    const sources = ["01 - A very long title for a screening with friends in the evening.webm", "02 - Evening.webm"]
        .map(name => ({ name, mimeType: "video/webm", buffer: fs.readFileSync(video) }));
    const fit = async label => {
        await phone.screenshot({ path: path.join(output, label + ".png"), fullPage: true });
        const excess = await phone.evaluate(() => [document.documentElement, ...document.querySelectorAll("dialog[open]")]
            .map(element => element.scrollWidth - element.clientWidth));
        assert(excess.every(px => px <= 1), label + " overflows " + excess);
    };
    phone.on("websocket", ws => ws.on("framesent", ({payload}) => sent.push(JSON.parse(payload))));
    for (const page of [host, phone]) {
        page.on("pageerror", e => errors.push(e.message));
        await page.goto(url + "/#room=Friday%20screening");
        await page.fill("#name", page === phone ? "Sam" : "Rin");
        if (page === phone) {
            await fit("phone-join");
            await phone.tap("#settingsButton");
            await phone.fill("#quorum", "65");
            await phone.selectOption("#namePrivacy", "DoNotSend");
            await phone.selectOption("#sizePrivacy", "DoNotSend");
            await fit("phone-settings");
            await phone.tap("#preferences .primary");
            await phone.tap("#connect");
        } else await page.click("#connect");
        await page.waitForSelector("#session");
        await waitForFilePicker(page);
        await page.setInputFiles("#file", sources);
        await page.waitForSelector("#toggle:enabled");
    }
    await fit("phone-player");
    await phone.tap("#full");
    await phone.waitForSelector("#stage:fullscreen.idle");
    const touchTime = await phone.evaluate(() => document.querySelector("#video").currentTime);
    await phone.touchscreen.tap(195, 330);
    await phone.waitForSelector("#stage:fullscreen:not(.idle)");
    assert(await phone.evaluate(t => {
        const video = document.querySelector("#video");
        return video.paused && Math.abs(video.currentTime - t) < .3;
    }, touchTime), "revealing controls must not start the room");
    await phone.tap("#full");
    await phone.waitForFunction(() => !document.fullscreenElement);
    await phone.evaluate(() => { document.querySelector("#stage").requestFullscreen = undefined; });
    await phone.tap("#full");
    await phone.waitForSelector("#stage.fullscreen.idle");
    assert(await phone.locator("#stage").evaluate(stage => stage.clientHeight >= innerHeight - 1));
    await phone.touchscreen.tap(195, 330);
    await phone.waitForSelector("#stage.fullscreen:not(.idle)");
    await phone.tap("#full");
    await phone.waitForSelector("#stage:not(.fullscreen)");
    await phone.tap("#trackOptions");
    await phone.waitForSelector("#addSubtitle");
    await phone.tap("#trackOptions");
    await phone.tap("#ahead");
    const time = page => page.evaluate(() => document.querySelector("video").currentTime);
    await until("touch seek", async () => Math.abs(await time(host) - 10) < 0.3);
    await phone.tap("#undoSeek");
    await until("undo seek", async () => await time(host) < 0.3);
    await phone.tap("#settingsButton");
    await phone.fill("#offset", "2.5");
    await phone.tap("#preferences .primary");
    await until("personal offset", async () => Math.abs(await time(phone) - 2.5) < 0.3);
    assert(await time(host) < 0.3);
    await phone.tap("#ahead");
    await until("offset is private", async () => Math.abs(await time(host) - 10) < 0.3);
    const publications = sent.filter(f => f.Set?.file?.name);
    assert(publications.length && publications.every(f => !JSON.stringify(f.Set.file).includes("screening")));
    await phone.tap("#ready");
    await phone.waitForSelector('#ready[aria-pressed="true"]');
    await host.fill("#message", "Hello on mobile");
    await host.press("#message", "Enter");
    await phone.waitForSelector("#unread:not(:empty)");
    await phone.tap("button[data-panel=messages]");
    await phone.getByText("Hello on mobile").waitFor();
    await phone.fill("#message", "Hello from my phone");
    await phone.tap("#chat button");
    await host.getByText("Hello from my phone").waitFor();
    await fit("phone-chat");
    await phone.fill("#message", "/seek 0:15");
    await phone.tap("#chat button");
    await until("shared slash command", async () => Math.abs(await time(host) - 15) < 0.3);
    assert(!JSON.stringify(sent).includes("/seek"));
    await phone.fill("#message", "/help");
    await phone.tap("#chat button");
    await phone.getByText("Commands · only you").waitFor();
    for (let i = 0; i < 4; i++) {
        await phone.fill("#message", "/help");
        await phone.tap("#chat button");
    }
    const log = phone.locator("#log");
    const bottomGap = () => log.evaluate(node => node.scrollHeight - node.clientHeight - node.scrollTop);
    assert(await log.evaluate(node => node.scrollTop > 0), "history needs to overflow");
    await log.evaluate(node => { node.scrollTop = 0; });
    await host.fill("#message", "Reply while reading");
    await host.press("#message", "Enter");
    await phone.getByText("Reply while reading").waitFor({ state: "attached" });
    assert.equal(await log.evaluate(node => node.scrollTop), 0, "incoming message displaced the reader");
    assert.equal(await phone.textContent("#unread"), "1");
    await log.evaluate(node => { node.scrollTop = node.scrollHeight; });
    await phone.waitForSelector("#unread:empty", { state: "attached" });
    await host.fill("#message", "Reply at the end");
    await host.press("#message", "Enter");
    await phone.getByText("Reply at the end").waitFor({ state: "attached" });
    assert(await bottomGap() <= 1, "chat should follow new messages at the end");
    await phone.tap("button[data-panel=members]");
    await phone.waitForSelector("#people li:nth-child(2)");
    await phone.tap("button[data-panel=queue]");
    await phone.tap("#manageList");
    // Let a slow read finish after leaving the editor and opening it again.
    await phone.evaluate(() => {
        const read = File.prototype.text;
        File.prototype.text = function () {
            File.prototype.text = read;
            const text = read.call(this);
            return new Promise(resolve => { window.finishImport = async () => resolve(await text); });
        };
    });
    await phone.setInputFiles("#listFile", { name: "slow.txt", mimeType: "text/plain",
        buffer: Buffer.from("Abandoned.webm\n") });
    await phone.tap("#closeList");
    await phone.tap("#manageList");
    await phone.evaluate(() => window.finishImport());
    await phone.check("#insertNext");
    await phone.setInputFiles("#listFile", { name: "test.m3u8", mimeType: "text/plain",
        buffer: Buffer.from("#EXTM3U\n#EXTINF:123,interlude\n/private/folder/Interlude.webm\n") });
    await host.locator("#items button").nth(1).filter({hasText:"Interlude"}).waitFor();
    assert(!JSON.stringify(sent).includes("Abandoned.webm"), "a closed editor published a stale import");
    assert(!JSON.stringify(sent).includes("/private/"));
    await fit("phone-edit");
    await phone.tap("#closeList");
    for (const [width, height] of [[320,568],[844,390],[768,1024]]) {
        await phone.setViewportSize({width,height});
        await fit("player-" + width);
        await phone.tap("#mute");
        await phone.tap("#manageSources");
        await fit("sources-" + width);
        await phone.tap("#closeSources");
    }
    assert.equal(sent.filter(f => f.Hello).length, 1);
    await phone.tap("button[data-panel=messages]");
    await log.evaluate(node => { node.scrollTop = 0; });
    await host.fill("#message", "Keep this unread");
    await host.press("#message", "Enter");
    await phone.waitForSelector("#unread:not(:empty)");
    await phone.evaluate(() => window.disconnectRoom());
    await phone.waitForSelector("#connection.offline");
    await phone.waitForSelector("#connection:not(.offline)");
    assert.deepEqual(await phone.evaluate(() => [
        document.querySelector("#panels [aria-pressed=true]").dataset.panel,
        document.getElementById("log").scrollTop,
        document.getElementById("unread").textContent,
        document.title,
    ]), ["messages", 0, "1", "(1) Friday screening · Sorotte"], "same-room reconnect interrupted chat");
    await phone.close();
    await host.close();
}

// Hold the editing tab's inbound frames until the other tab has applied
// the edit. This order is legal even over loopback on the same machine.
async function installEditDelay(page) {
    await page.addInitScript(() => {
        const frames = [];
        let hold = false;
        let holdAfterPlaylist = false;
        let holdBeforeList = false;
        window.holdRoster = () => { holdBeforeList = true; };
        window.holdEdit = () => { hold = true; };
        window.holdAfterPlaylist = () => { holdAfterPlaylist = true; };
        window.releaseEdit = () => {
            holdBeforeList = false;
            hold = false;
            for (const deliver of frames.splice(0)) deliver();
        };
        window.WebSocket = class extends WebSocket {
            set onmessage(handler) {
                super.onmessage = event => {
                    if (holdBeforeList && JSON.parse(event.data).List) {
                        holdBeforeList = false;
                        hold = true;
                    }
                    if (hold) frames.push(() => handler(event));
                    else {
                        if (holdAfterPlaylist && JSON.parse(event.data).Set?.playlistChange) {
                            holdAfterPlaylist = false;
                            hold = true;
                        }
                        handler(event);
                    }
                };
            }
        };
    });
}

async function completionFixture(url) {
    const files = ["One.webm", "Two.webm", "Three.webm"].map(name =>
        ({ name, mimeType: "video/webm", buffer: fs.readFileSync(video) }));
    const pages = [await newPage(), await newPage()];
    const [first, second] = pages;
    await installEditDelay(first);
    for (const page of pages) {
        page.on("pageerror", e => errors.push(e.message));
        await page.goto(url + "/#room=Finish");
        await page.fill("#name", page === first ? "First" : "Second");
        await page.click("#connect");
        await page.waitForSelector("#session");
        await waitForFilePicker(page);
        await page.setInputFiles("#file", files);
        await page.waitForSelector("#toggle:enabled");
    }
    async function finish() {
        for (const page of pages) await page.waitForFunction(() =>
            document.querySelector("#position:enabled")?.max > 49 && document.querySelector("video").readyState >= 2);
        await first.locator("#position").evaluate(element => {
            element.value = "48.7";
            element.dispatchEvent(new Event("change"));
        });
        for (const page of pages) await page.waitForFunction(() => document.querySelector("video").currentTime > 48);
        if (await first.innerText("#toggle") === "Play") await first.click("#toggle");
    }
    await finish();
    for (const page of pages) await page.waitForFunction(() => document.querySelector("#title").textContent === "Two.webm" &&
        document.querySelector("video").currentTime < 4 && !document.querySelector("#toggle").disabled);
    await second.locator("#items button").nth(2).click();
    await first.waitForFunction(() => document.querySelector("#title").textContent === "Three.webm" &&
        !document.querySelector("#toggle").disabled);
    await finish();
    for (const page of pages) await page.waitForFunction(() => document.querySelector("#toggle").textContent === "Play" &&
        document.querySelector("video").currentTime > 49);
    for (const page of pages) {
        await page.click("#settingsButton");
        await page.check("#loopList");
        await page.click("#preferences .primary");
    }
    await first.click("#toggle");
    await first.waitForFunction(() => document.querySelector("video").currentTime < 4 && !document.querySelector("video").paused);
    await finish();
    for (const page of pages) {
        await page.waitForFunction(() => document.querySelector("#title").textContent === "One.webm");
        await page.click("#settingsButton");
        await page.check("#loopOne");
        await page.uncheck("#loopList");
        await page.click("#preferences .primary");
    }
    await first.click("#manageList");
    for (const name of ["Three.webm", "Two.webm"]) {
        await first.evaluate(() => window.holdEdit());
        await first.getByRole("button", {name: "Remove " + name}).click();
        await second.locator("#items button").filter({hasText: name}).waitFor({state: "detached"});
        assert(await first.locator("#position").isDisabled(), "a seek would carry the previous revision");
        await first.evaluate(() => window.releaseEdit());
        await first.waitForSelector("#position:enabled");
    }
    await first.click("#closeList");
    await finish();
    for (const page of pages) {
        await page.waitForFunction(() => document.querySelector("video").currentTime < 5 && !document.querySelector("video").ended);
        await page.close();
    }
}

async function playlistFixture(url) {
    const files = ["One.webm", "Two.webm", "Three.webm", "Private.webm"].map(name =>
        ({ name, mimeType: "video/webm", buffer: fs.readFileSync(video) }));
    const first = await newPage(), second = await newPage();
    await installEditDelay(first);
    const edits = [], reports = new Map();
    const row = (page, index) => page.locator("#items button").nth(index);
    const current = (page, name, preparing = false) => page.waitForFunction(({ name, preparing }) =>
        document.querySelector('#items button[aria-current="true"]')?.textContent.endsWith(name) &&
        document.querySelector("#title").textContent === name && document.querySelector("#position").disabled === preparing,
    { name, preparing });
    for (const page of [first, second]) {
        page.setDefaultTimeout(6000);
        page.on("pageerror", e => errors.push(e.message));
        page.on("websocket", ws => ws.on("framesent", ({ payload }) => {
            if (payload.includes("Private.webm")) errors.push("Unmatched local file disclosed");
            const state = JSON.parse(payload).State;
            if (state?.sorottePlaybackBarrierV1 || state?.sorotteReadinessV2) {
                if (!reports.has(page)) reports.set(page, []);
                reports.get(page).push(state);
            }
            const edit = JSON.parse(payload).Set?.playlistChange;
            if (edit) edits.push(edit.files);
        }));
        await page.goto(url + "/#room=Episodes");
        await page.fill("#name", page === first ? "Owner" : "Guest");
        await page.click("#connect");
        await page.waitForSelector("#session");
        if (page === first) {
            await page.setInputFiles("#file", files.slice(0, 2));
            await current(page, "One.webm");
            const captions = page.locator("#subtitleTrack");
            await page.setInputFiles("#subtitleFile", { name: "example.vtt", mimeType: "text/vtt",
                buffer: Buffer.from("WEBVTT\n\n00:00.000 --> 00:04.000\nTea &amp; <i>cake</i> &lt;3\n") });
            await captions.locator("option:checked").filter({ hasText: "example.vtt" }).waitFor({ state: "attached" });
            await page.setInputFiles("#subtitleFile", { name: "empty.srt", mimeType: "text/plain",
                buffer: Buffer.from("Not a subtitle\n") });
            await page.locator("#notice").filter({ hasText: "Choose an SRT" }).waitFor({ state: "attached" });
            await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
            assert.deepEqual(await page.evaluate(() => {
                const tracks = Array.from(document.querySelector("video").textTracks);
                return {
                    options: Array.from(document.querySelector("#subtitleTrack").options, option => option.text),
                    tracks: tracks.map(track => track.label),
                    visible: tracks.filter(track => track.mode === "showing").map(track => track.cues[0]?.getCueAsHTML().textContent),
                };
            }), { options: ["Off", "example.vtt"], tracks: ["example.vtt"], visible: ["Tea & cake <3"] });
            // Finish an older file read after the viewer has chosen a second track.
            const active = await page.evaluate(async () => {
                const input = document.querySelector("#subtitleFile");
                const choose = (name, delay) => {
                    const files = new DataTransfer();
                    const file = new File(["1\n00:00:00,000 --> 00:00:04,000\n" + name], name);
                    if (delay) file.text = () => delay.then(() => File.prototype.text.call(file));
                    files.items.add(file);
                    input.files = files.files;
                    return input.onchange({ target: input });
                };
                let release;
                const slow = choose("first.srt", new Promise(resolve => { release = resolve; }));
                await choose("second.srt");
                release();
                await slow;
                const menu = document.querySelector("#subtitleTrack");
                const latest = menu.selectedOptions[0].text;
                const pending = choose("third.srt", new Promise(resolve => { release = resolve; }));
                menu.value = "";
                menu.dispatchEvent(new Event("change"));
                release();
                await pending;
                return [latest, menu.selectedOptions[0].text];
            });
            assert.deepEqual(active, ["second.srt", "Off"], "a slow read must not override the last subtitle choice");
            await row(page, 1).click();
            await current(page, "Two.webm");
            await page.click("#ahead");
            await until("seek in second episode", () => page.evaluate(() => document.querySelector("video").currentTime > 9));
        }
    }
    assert.deepEqual(await second.locator("#items button").allTextContents(), ["1. One.webm", "2. Two.webm"]);
    assert.equal(await second.innerText("#waiting"), "Two.webm");
    assert(await second.locator("#video").isHidden());
    await second.setInputFiles("#file", [files[1], files[3], files[0]]);
    await current(second, "Two.webm");
    await until("late join at room time", () => second.evaluate(() => document.querySelector("video").currentTime > 9));
    await second.setInputFiles("#moreFiles", [files[1], files[2]]);
    await row(first, 2).waitFor();
    assert.deepEqual(edits, [["One.webm", "Two.webm"], ["One.webm", "Two.webm", "Three.webm"]]);
    assert.equal(await row(first, 1).getAttribute("aria-current"), "true");
    assert(await first.evaluate(() => document.querySelector("video").currentTime > 9));
    await first.screenshot({ path: path.join(output, "playlist.png") });
    await row(second, 0).click();
    for (const page of [first, second]) {
        await current(page, "One.webm");
        assert(await page.evaluate(() => document.querySelector("video").paused && document.querySelector("video").currentTime < 0.25));
    }
    await row(first, 2).click();
    await current(second, "Three.webm");
    await first.waitForSelector("#empty");
    assert.equal(await first.innerText("#waiting"), "Three.webm");
    await first.waitForSelector("#retryMatch");
    assert.match(await first.innerText("#sourceHint"), /No local folders/);
    await first.click("#retryMatch");
    await first.waitForSelector("#retryMatch");
    await first.setInputFiles("#file", files[2]);
    await current(first, "Three.webm");
    assert.equal(edits.length, 2);
    // Trigger both before the first WebSocket response can be delivered.
    // Play must apply to the accepted seek, never the old room position.
    await first.evaluate(() => {
        document.querySelector("#ahead").click();
        document.querySelector("#toggle").click();
    });
    for (const page of [first, second]) {
        await until("Play immediately following a seek", () => page.evaluate(() => {
            const video = document.querySelector("video");
            return !video.paused && video.currentTime > 10.5;
        }));
    }
    await first.click("#toggle");
    await until("paused before edit", () => second.evaluate(() => document.querySelector("video").paused));
    await first.click("#manageList");
    await first.evaluate(() => window.holdEdit());
    await first.getByRole("button", {name: "Move Three.webm up"}).click();
    await until("retained selection", async () => await row(second, 1).getAttribute("aria-current") === "true");
    assert(await second.evaluate(() => document.querySelector("video").currentTime > 10));
    const removeOne = first.getByRole("button", {name: "Remove One.webm"});
    assert(await removeOne.isDisabled(), "cannot delete against the superseded order");
    await first.evaluate(() => window.releaseEdit());
    await removeOne.click();
    await until("removed previous item", async () => await row(second, 0).getAttribute("aria-current") === "true");
    await first.click("#undoList");
    await until("undo", async () => await second.locator("#items button").count() === 3);
    await first.click("#closeList");
    await first.click("#settingsButton");
    await first.selectOption("#start", "allEligible");
    await first.screenshot({path: path.join(output, "settings.png")});
    await first.uncheck("#slow");
    await first.click("#preferences .primary");
    await row(first, 0).click();
    for (const page of [first, second]) {
        await current(page, "One.webm", true);
        await page.getByText("Waiting for viewers", {exact:true}).waitFor();
        await page.click("#ready");
    }
    for (const page of [first, second]) {
        await current(page, "One.webm");
        await until("coordinated start", () => page.evaluate(() => document.querySelector("video").currentTime > 0.4));
        await until("observed playback ack", () => reports.get(page)?.some(s => s.sorottePlaybackBarrierV1?.started));
        assert(reports.get(page).some(s => s.sorotteReadinessV2?.technical));
        await page.locator("#people .phase").filter({hasText:"Playing"}).first().waitFor();
    }
    await first.click("#manageList");
    await first.getByRole("button", {name: "Remove One.webm"}).click();
    await current(second, "Three.webm");
    first.once("dialog", dialog => dialog.accept());
    await first.click("#clearList");
    await second.waitForSelector("#empty");
    await first.click("#closeList");
    await first.reload();
    await first.waitForSelector("#session");
    await first.click("#settingsButton");
    assert.equal(await first.inputValue("#start"), "allEligible");
    assert.equal(await first.isChecked("#slow"), false);
    await first.close();
    await second.close();
    console.log("Editing, readiness V2, coordinated start, status, reload and preferences passed.");
    console.log("Late join at a nonzero row and position, local matching, append, shared selection and missing copy passed.");
}

async function localPlexFixture(url, tcp, legacy = false, crossServer = false, history = false) {
    const timeline = [];
    let holdStop, holdMatch;
    const roomName = legacy ? "Legacy" : "Local";
    const link = url + "/#room=" + roomName;
    const name = legacy ? "Episode 02 [1080p].webm" : "Episode 02 [1080p].mkv";
    const mimeType = legacy ? "video/webm" : "video/x-matroska";
    const bytes = fs.readFileSync(legacy ? video : mkv);
    const host = legacy ? new net.Socket() : await newPage();
    const guest = await newPage();
    if (!legacy) await watchAudio(guest);
    const sent = [], lookups = [];
    guest.setDefaultTimeout(8000);
    guest.on("pageerror", e => errors.push(e.message));
    guest.on("websocket", ws => ws.on("framesent", ({ payload }) => sent.push(payload)));
    const server = "https://library.plex.direct:32400";
    const unreachable = "https://offline.plex.direct:32400";
    const slowLocal = !legacy && !crossServer && !history;
    const staleRequests = [];
    let fallbackMs;
    const item = (id, file, duration = legacy ? 50000 : 20000) => ({ ratingKey: String(id), type: "episode", title: "Episode " + id,
        duration, Media: [
            { Part: [{ file: "/private/wrong-version.webm", size: bytes.length + 1, key: "/library/parts/1/bad.webm" }] },
            { Part: [{ file: "/private/" + file, size: String(bytes.length), key: "/library/parts/" + id + "/video.webm" }] },
        ] });
    let scenario = legacy ? "renamed" : "direct";
    await guest.route("https://**/*", async route => {
        const req = route.request();
        const u = new URL(req.url());
        const headers = { "Access-Control-Allow-Origin": "*", "Access-Control-Allow-Headers": "*",
            "Access-Control-Allow-Methods": "GET, POST, OPTIONS" };
        const respond = json => route.fulfill({ headers, json });
        if (req.method() === "OPTIONS") return route.fulfill({ status: 204, headers });
        if (u.origin === "https://plex.tv") {
            if (u.pathname === "/api/v2/pins") return respond({ id: 17, code: "test-code" });
            if (u.pathname === "/api/v2/pins/17") return respond({ authToken: "account-secret" });
            if (u.pathname === "/api/v2/resources") return respond([{ provides: "server", name: "Library",
                clientIdentifier: "library", accessToken: "server-secret", connections: [
                    ...(slowLocal ? [{ uri: unreachable, local: true }] : []), { uri: server, local: false },
                ] }]);
        }
        if (u.origin === unreachable) {
            // The server advertises a LAN address the remote viewer can't reach.
            // Keep it pending until the browser cancels the request.
            staleRequests.push(Date.now());
            return;
        }
        if (u.origin === server && req.headers()["x-plex-token"] === "server-secret") {
            if (slowLocal && staleRequests.length) fallbackMs ??= Date.now() - staleRequests[0];
            if (u.pathname === "/hubs/search") return respond({ MediaContainer: { Metadata: [
                { title: "Manual search result", ratingKey: "42", type: "movie" },
            ] } });
            if (history && u.pathname === "/:/timeline") {
                timeline.push(u.searchParams.get("state"));
                if (holdStop && timeline.at(-1) === "stopped") await holdStop;
                return respond({});
            }
            if (u.pathname === "/library/sections") return respond({ MediaContainer: { Directory: [
                { key: "1", type: "movie" }, { key: "2", type: "show" }, { key: "3", type: "artist" }] } });
            if (/^\/library\/sections\/[12]\/all$/.test(u.pathname)) {
                const file = u.searchParams.get("file"), size = u.searchParams.get("mediaSize");
                lookups.push({ file, size, type: u.searchParams.get("type") });
                let rows = [];
                if (u.pathname.includes("/2/") && u.searchParams.get("type") === "4") {
                    if (file === name && scenario === "direct") rows = [item(22, name)];
                    if (file === name && scenario === "ambiguous") {
                        if (holdMatch) await holdMatch;
                        rows = [item(22, name), item(23, name)];
                    }
                    if (size === String(bytes.length) && scenario === "renamed") rows = [item(22, "S01E02 [987].webm")];
                }
                return respond({ MediaContainer: { totalSize: rows.length, size: rows.length, Metadata: rows } });
            }
        }
        if (u.origin === server && u.pathname === "/library/parts/22/video.webm" &&
            u.searchParams.get("X-Plex-Token") === "server-secret") {
            const start = Number(/bytes=(\d+)-/.exec(req.headers().range)?.[1] || 0);
            return route.fulfill({ status: 206, contentType: mimeType, body: bytes.subarray(start),
                headers: { ...headers, "Access-Control-Expose-Headers": "Content-Range, Accept-Ranges",
                    "Accept-Ranges": "bytes", "Content-Range": "bytes " + start + "-" + (bytes.length - 1) + "/" + bytes.length } });
        }
        errors.push("Unexpected local match request for " + u.pathname);
        return route.abort();
    });
    try {
        if (history) {
            await disconnectable(guest);
            await guest.goto(link);
            await guest.fill("#name", "History");
            await guest.click("#settingsButton");
            await guest.check("#history");
            await guest.click("#preferences .primary");
            await guest.click("#connect");
            await guest.waitForSelector("#session");
            await guest.setInputFiles("#file", {name, mimeType, buffer:bytes});
            await guest.waitForSelector("#toggle:enabled");
            await guest.click("#manageSources");
            await guest.click("#configurePlex");
            await guest.click("#linkPlex");
            await guest.waitForSelector("#search");
            await guest.click("#closePlex");
            await guest.click("#closeSources");
            await until("post-login lookup", () => lookups.length >= 2);
            assert.deepEqual(timeline, []);
            const command = async value => {
                await guest.fill("#message", "/" + value);
                await guest.press("#message", "Enter");
            };
            const settings = async (offset, enabled = true) => {
                await guest.click("#settingsButton");
                await guest.fill("#offset", String(offset));
                await guest.setChecked("#history", enabled);
                await guest.click("#preferences .primary");
            };
            const pausedAt = time => guest.waitForFunction(time => {
                const v = document.querySelector("video");
                return v.paused && !v.seeking && Math.abs(v.currentTime - time) < 0.5;
            }, time);
            for (const action of ["disabled", "settings", "chat"]) {
                const enabled = action !== "disabled";
                await command("seek 2");
                await pausedAt(2);
                await settings(16, enabled);
                await pausedAt(18);
                let release;
                if (action === "chat") holdStop = new Promise(resolve => { release = resolve; });
                const start = timeline.length;
                try {
                    await guest.click("#toggle");
                    await guest.waitForFunction(() => document.querySelector("video").ended);
                    if (enabled) await until("local end", () => timeline.slice(start).at(-1) === "stopped");
                    const stopped = timeline.length;
                    if (action === "settings") await settings(0);
                    else await command("offset 0");
                    await guest.waitForFunction(() => {
                        const v = document.querySelector("video");
                        return !v.ended && !v.seeking && !v.paused && v.currentTime < 13;
                    });
                    if (release) assert.equal(timeline.length, stopped, "resume waits for the previous stop");
                } finally {
                    release?.();
                    holdStop = null;
                }
                if (enabled) await until("resumed after local end", () => timeline.at(-1) === "playing");
                await guest.click("#toggle");
                await guest.waitForFunction(() => document.querySelector("video").paused);
                if (enabled) await until("pause after local end", () => timeline.at(-1) === "paused");
                else assert.deepEqual(timeline, []);
                timeline.length = 0;
            }
            await guest.click("#toggle");
            await until("playing report", () => timeline.includes("playing"));
            await guest.click("#toggle");
            await until("pause report", () => timeline.includes("paused"));
            await guest.click("#toggle");
            await until("resumed report", () => timeline.at(-1) === "playing");
            await guest.evaluate(() => window.disconnectRoom());
            await until("suspended report", () => timeline.at(-1) === "paused");
            assert(await guest.locator("video").evaluate(video => video.paused));
            await guest.click("#leave");
            await until("final stop", () => timeline.at(-1) === "stopped");
            assert.deepEqual(timeline, ["playing", "paused", "playing", "paused", "stopped"]);
            return;
        }
        if (legacy) {
            await once(host.connect(tcp, "127.0.0.1"), "connect");
            host.write(JSON.stringify({ Hello: { username: "First", room: { name: roomName }, version: "1.7.5" } }) + "\n");
            const announce = (name, size = bytes.length) =>
                host.write(JSON.stringify({ Set: { file: { name, size, duration: 50 } } }) + "\n");
            const local = await newPage();
            await disconnectable(local);
            const frames = [];
            local.on("pageerror", error => errors.push(error.message));
            local.on("websocket", ws => ws.on("framesent", f => frames.push(JSON.parse(f.payload))));
            await local.addInitScript(() => localStorage.setItem("sorotte.playback",
                JSON.stringify({ namePrivacy: "DoNotSend", sizePrivacy: "DoNotSend" })));
            await local.goto(link);
            await local.fill("#name", "Local");
            await local.click("#connect");
            const waiting = video => local.locator("#waiting").filter({ hasText: video }).waitFor();
            const choose = async () => {
                const [picker] = await Promise.all([local.waitForEvent("filechooser"),
                    local.getByRole("button", { name: "Open local copy" }).click()]);
                return picker;
            };
            const copy = { name: "Personal.webm", mimeType, buffer: bytes };
            // Witness a playlist clear. Its last roster must not reopen
            // the removed row or prevent a new file-only announcement.
            const editor = await newPage();
            await editor.goto(link);
            await editor.fill("#name", "Editor");
            await editor.click("#connect");
            await editor.waitForSelector("#session");
            await editor.setInputFiles("#file", { ...copy, name: "Past.webm" });
            await editor.waitForSelector("#toggle:enabled");
            await local.waitForSelector("#items button[aria-current=true]");
            await local.locator("#people").filter({ hasText: "Past.webm" }).waitFor({ state: "attached" });
            // This host never changes any disclosed metadata. Clearing
            // the playlist must retire its old publication and allow it
            // to share the identical file again, even without a withdrawal.
            announce(name);
            await local.locator("#people").filter({ hasText: name }).waitFor({ state: "attached" });
            await editor.fill("#message", "/delete 1");
            await editor.press("#message", "Enter");
            await local.waitForSelector("#items button", { state: "detached" });
            await local.getByRole("button", { name: "Open videos" }).waitFor();
            await local.locator("#people").filter({ hasText: name }).waitFor({ state: "detached" });
            await editor.close();
            announce(name);
            await waiting(name);
            const abandoned = await choose();
            host.write(JSON.stringify({ Set: { file: {} } }) + "\n");
            await local.getByRole("button", { name: "Open videos" }).waitFor();
            await abandoned.setFiles(copy);
            await local.locator("#notice").filter({ hasText: "selection changed" }).waitFor();
            assert(!frames.some(m => m.Set?.playlistChange));
            announce(name);
            await waiting(name);
            const stale = await choose();
            announce("Other.webm");
            await waiting("Other.webm");
            await stale.setFiles(copy);
            await local.locator("#notice").filter({ hasText: "selection changed" }).waitFor();
            announce(name);
            await waiting(name);
            await (await choose()).setFiles([copy, { ...copy, name: "Extra.webm" }]);
            await local.locator("#notice").filter({ hasText: "Choose one video" }).waitFor();
            assert(!frames.some(m => m.Set?.file?.name));
            await (await choose()).setFiles(copy);
            await local.waitForSelector("#toggle:enabled");
            await until("private file-only copy", () => frames.some(m =>
                m.Set?.file?.name === "**Hidden filename**" && m.Set.file.size === 0));
            assert.doesNotMatch(JSON.stringify(frames), /Personal\.webm|Extra\.webm/);
            assert(!frames.some(m => m.Set?.playlistChange || m.Set?.playlistIndex ||
                m.Set?.sorottePlaybackBarrierV1 || m.State?.playstate));
            // Disagreeing names make automatic resolution ambiguous. The
            // private picker still attaches without publishing a playlist.
            const other = await newPage();
            const announcements = [];
            other.on("websocket", ws => ws.on("framesent", f => announcements.push(JSON.parse(f.payload))));
            await other.goto(link);
            await other.fill("#name", "Second");
            await other.click("#connect");
            await other.getByRole("button", { name: "Open local copy" }).waitFor();
            await other.setInputFiles("#file", { ...copy, name: "Alternate.webm" });
            await other.waitForSelector("#toggle:enabled");
            assert(!announcements.some(m => m.Set?.playlistChange || m.Set?.playlistIndex));
            await other.close();

            const command = async (page, text) => {
                await page.fill("#message", "/" + text);
                await page.press("#message", "Enter");
            };
            const at = time => local.waitForFunction(time => {
                const video = document.querySelector("video");
                return !video.seeking && Math.abs(video.currentTime - time) < 0.5;
            }, time);
            await command(local, "seek 17");
            await at(17);
            await local.setInputFiles("#subtitleFile", { name: "Track.srt", mimeType: "text/plain",
                buffer: Buffer.from("1\n00:00:01,000 --> 00:00:45,500\nStay here\n") });
            const track = local.locator("#subtitleTrack option:checked");
            await until("selected external subtitle", async () => (await track.textContent()) === "Track.srt");
            announce("**Hidden filename**");
            await local.locator("#people").filter({ hasText: name }).waitFor({ state: "detached" });
            assert.equal(await track.textContent(), "Track.srt");
            announce(name);
            await local.locator("#people").filter({ hasText: name }).waitFor({ state: "attached" });
            // A later participant can update Set.file directly without a
            // withdrawal. It must not become the host by sorting first in
            // a fresh roster when the existing viewer reconnects.
            const guestCopy = new net.Socket();
            try {
                await once(guestCopy.connect(tcp, "127.0.0.1"), "connect");
                guestCopy.write(JSON.stringify({ Hello: { username: "Another", room: { name: roomName }, version: "1.7.5" } }) + "\n");
                const publish = file => guestCopy.write(JSON.stringify({ Set: { file: {
                    name: file, size: bytes.length, duration: 50,
                } } }) + "\n");
                publish(name);
                const people = local.locator("#people");
                await people.filter({ hasText: "Another" }).waitFor({ state: "attached" });
                await local.evaluate(() => { window.originalVideo = document.querySelector("video"); });
                publish("Changed copy.webm");
                await people.filter({ hasText: "Changed copy.webm" }).waitFor({ state: "attached" });
                assert.equal(await track.textContent(), "Track.srt");
                publish(name);
                await people.filter({ hasText: "Changed copy.webm" }).waitFor({ state: "detached" });
                await local.evaluate(() => window.disconnectRoom());
                await local.waitForSelector("#connection.offline");
                announce(name, 0);
                publish("While offline.webm");
                await local.waitForSelector("#toggle:enabled");
                await people.filter({ hasText: "While offline.webm" }).waitFor({ state: "attached" });
            } finally {
                guestCopy.destroy();
            }
            await command(local, "seek 23");
            await at(23);
            assert(await local.evaluate(() => document.querySelector("video") === window.originalVideo));
            assert.equal(await track.textContent(), "Track.srt");

            // With a positive offset the decoder stays on its last frame
            // across the rewind. Both pauses must wait for the room clock.
            await command(local, "offset 12");
            for (const count of [1, 2]) {
                const start = frames.length;
                await command(local, "seek 48");
                await until("seek to 48", () => frames.slice(start).some(m => m.State?.playstate?.position === 48));
                await at(50);
                await local.click("#toggle");
                await until("file-only completion " + count, () =>
                    frames.filter(m => m.State?.playstate?.sorotteFileCompletion).length === count);
                await local.locator("#toggle").filter({ hasText: "Play" }).waitFor();
            }
            const phone = await newPage();
            await installEditDelay(phone);
            const controls = [];
            phone.on("websocket", ws => ws.on("framesent", f => {
                const state = JSON.parse(f.payload).State?.playstate;
                if (state?.doSeek) controls.push(state.position);
            }));
            await phone.goto(link);
            await phone.fill("#name", "Late");
            await phone.check("#remoteOnly");
            await phone.click("#connect");
            const replayStart = frames.length;
            const phase = phone.locator("#people li").filter({ hasText: "Local" }).locator(".phase");
            await phase.filter({ hasText: "Ended" }).waitFor({ state: "attached" });
            await phone.click("#toggle:enabled");
            await local.waitForFunction(() => {
                const video = document.querySelector("video");
                return !video.paused && video.currentTime > 11 && video.currentTime < 16;
            });
            await phase.filter({ hasText: "Playing" }).waitFor({ state: "attached" });
            assert(!frames.slice(replayStart).some(m => m.Set?.file && !m.Set.file.name));
            await phone.click("#toggle");
            await local.locator("#toggle").filter({ hasText: "Play" }).waitFor();

            // A different host file while away must release both the old
            // video and its private captions without announcing that copy.
            await local.evaluate(() => window.disconnectRoom());
            await local.waitForSelector("#connection.offline");
            const start = frames.length;
            announce("Changed.webm");
            await waiting("Changed.webm");
            assert.equal(await local.locator("#subtitleTrack option").count(), 1);
            assert(!frames.slice(start).some(m => m.Set?.file?.name));
            await local.close();

            // A paused, file-only switch invalidates both the accepted
            // Undo origin and a gesture that has yet to send its first seek.
            const slider = phone.locator("#position");
            await phone.locator("#people").filter({ hasText: "Changed.webm" }).waitFor({ state: "attached" });
            await phone.waitForSelector("#toggle:enabled");
            controls.length = 0;
            // Deliver the replacement clock first. A typed command must
            // survive the refresh without running against either video.
            await phone.evaluate(() => window.holdRoster());
            announce("Updated.webm");
            await phone.waitForSelector("#toggle:disabled");
            for (const text of ["play", "undo", "seek +10", "seek 7"]) {
                await command(phone, text);
                assert.equal(await phone.inputValue("#message"), "/" + text);
                assert.match(await phone.innerText("#notice"), /updating.*try again/i);
            }
            await phone.evaluate(() => window.releaseEdit());
            await phone.locator("#people").filter({ hasText: "Updated.webm" }).waitFor({ state: "attached" });
            await phone.waitForSelector("#toggle:enabled");
            assert.deepEqual(controls, []);
            assert.equal(await phone.innerText("#toggle"), "Play");
            await phone.press("#message", "Enter");
            assert.equal(await phone.inputValue("#message"), "");
            await until("paused remote seek", async () => Number(await slider.inputValue()) === 7);
            controls.length = 0;
            await slider.scrollIntoViewIfNeeded();
            const box = await slider.boundingBox();
            const move = fraction => phone.mouse.move(box.x + box.width * fraction, box.y + box.height / 2);
            // A temporary duration disagreement can hide and restore the
            // same range before mouseup, without replacing the host file.
            const longer = new net.Socket();
            try {
                await move(0.14);
                await phone.mouse.down();
                await move(0.66);
                assert(Number(await slider.inputValue()) > 25);
                await once(longer.connect(tcp, "127.0.0.1"), "connect");
                longer.write(JSON.stringify({ Hello: { username: "Longer", room: { name: roomName }, version: "1.7.5" } }) + "\n");
                longer.write(JSON.stringify({ Set: { file: { name: "Extra.webm", duration: 60 } } }) + "\n");
                await slider.waitFor({ state: "hidden" });
                assert.deepEqual(controls, []);
                longer.write(JSON.stringify({ Set: { file: {} } }) + "\n");
                await slider.waitFor({ state: "visible" });
                await phone.mouse.up();
                assert.equal(Number(await slider.inputValue()), 7);
                assert.deepEqual(controls, []);

                // Range keys emit change on each step. The still-held key
                // must be cancelled even between two completed steps.
                await slider.focus();
                await phone.keyboard.down("ArrowRight");
                await until("first step", () => controls.length === 1);
                longer.write(JSON.stringify({ Set: { file: { name: "Extra.webm", duration: 60 } } }) + "\n");
                await slider.waitFor({ state: "hidden" });
                longer.write(JSON.stringify({ Set: { file: {} } }) + "\n");
                await slider.waitFor({ state: "visible" });
                await slider.focus();
                await phone.keyboard.down("ArrowRight");
                await phone.keyboard.up("ArrowRight");
                await command(phone, "seek 7");
                await until("fresh seek after cancellation", () => controls.at(-1) === 7);
                assert.equal(controls.length, 2);
                controls.length = 0;
            } finally {
                longer.destroy();
            }
            await move(0.14);
            await phone.mouse.down();
            await move(0.66);
            assert(Number(await slider.inputValue()) > 25);
            announce(name);
            await phone.locator("#people").filter({ hasText: name }).waitFor({ state: "attached" });
            await phone.mouse.up();
            await phone.click("#undoSeek");
            await phone.locator("#notice").filter({ hasText: "no seek to undo" }).waitFor();
            assert.equal(Number(await slider.inputValue()), 7);
            assert.deepEqual(controls, []);

            // Browsers also emit a complete change on every key repeat.
            await slider.focus();
            await phone.keyboard.down("ArrowRight");
            await until("initial arrow seek", () => controls.length === 1);
            await until("arrow seek accepted", async () => Number(await slider.inputValue()) > 7);
            announce("Next.webm");
            await phone.locator("#people").filter({ hasText: "Next.webm" }).waitFor({ state: "attached" });
            // The slider can lose focus between Set.user and List. Test
            // both targets without depending on the clock polling interval.
            await slider.focus();
            await phone.keyboard.down("ArrowRight");
            await slider.blur();
            await phone.keyboard.down("ArrowRight");
            await phone.keyboard.up("ArrowRight");
            await phone.click("#undoSeek");
            await phone.locator("#notice").filter({ hasText: "no seek to undo" }).waitFor();
            assert.equal(controls.length, 1);

            // Hiding a focused range when the last copy leaves can fire
            // change immediately. The drag belongs to the departed video.
            await command(phone, "seek 7");
            await until("new seek settled", async () => Number(await slider.inputValue()) === 7);
            controls.length = 0;
            await move(0.14);
            await phone.mouse.down();
            await move(0.66);
            assert(Number(await slider.inputValue()) > 25);
            host.write(JSON.stringify({ Set: { file: {} } }) + "\n");
            await phone.locator("#people").filter({ hasText: "Next.webm" }).waitFor({ state: "detached" });
            assert.deepEqual(controls, []);
            announce(name);
            await phone.locator("#people").filter({ hasText: name }).waitFor({ state: "attached" });
            await phone.mouse.up();
            await phone.click("#undoSeek");
            await phone.locator("#notice").filter({ hasText: "no seek to undo" }).waitFor();
            assert.equal(Number(await slider.inputValue()), 7);
            assert.deepEqual(controls, []);
            await phone.close();
        } else {
            // A different Plex library has different tokens and item IDs.
            // Only the selected filename, size and duration are common.
            if (crossServer) await host.route("https://**/*", route => {
                const req = route.request();
                const u = new URL(req.url());
                const headers = { "Access-Control-Allow-Origin": "*", "Access-Control-Allow-Headers": "*",
                    "Access-Control-Allow-Methods": "GET, POST, OPTIONS" };
                const respond = json => route.fulfill({ headers, json });
                if (req.method() === "OPTIONS") return route.fulfill({ status: 204, headers });
                if (u.origin === "https://plex.tv") {
                    if (u.pathname === "/api/v2/pins") return respond({ id: 32, code: "test" });
                    if (u.pathname === "/api/v2/pins/32") return respond({ authToken: "owner-login" });
                    if (u.pathname === "/api/v2/resources") return respond([{ provides: "server", name: "Owner",
                        clientIdentifier: "other", accessToken: "owner-token",
                        connections: [{ uri: "https://owner.plex.direct:32400" }] }]);
                }
                if (u.hostname === "owner.plex.direct" && req.headers()["x-plex-token"] === "owner-token") {
                    if (u.pathname === "/hubs/search") return respond({ MediaContainer: {
                        Hub: [{ Metadata: [{ ratingKey: "75", title: "Playlist episode", type: "episode" }] }],
                    } });
                    if (u.pathname === "/library/metadata/75") {
                        const entry = item(75, name);
                        entry.Media.shift();
                        return respond({ MediaContainer: { Metadata: [entry] } });
                    }
                }
                if (u.pathname === "/library/parts/75/video.webm" && u.searchParams.get("X-Plex-Token") === "owner-token") {
                    const start = Number(/bytes=(\d+)-/.exec(req.headers().range)?.[1] || 0);
                    return route.fulfill({ status: 206, contentType: mimeType, body: bytes.subarray(start),
                        headers: { ...headers, "Access-Control-Expose-Headers": "Content-Range, Accept-Ranges",
                            "Accept-Ranges": "bytes", "Content-Range": "bytes " + start + "-" + (bytes.length - 1) + "/" + bytes.length } });
                }
                errors.push("Unexpected owner request " + u.pathname);
                return route.abort();
            });
            await host.goto(link);
            await host.click("#connect");
            await host.waitForSelector("#session");
            if (crossServer) {
                await host.click("#empty .plex");
                await host.click("#linkPlex");
                await host.fill("#query", "episode");
                await host.press("#query", "Enter");
                await host.getByText("Playlist episode", { exact: true }).click();
                await host.locator("#items button").filter({ hasText: "Plex" }).waitFor();
            } else await host.setInputFiles("#file", { name, mimeType, buffer: bytes });
            await host.waitForSelector("#toggle:enabled");
            await host.waitForFunction(name => document.querySelector("#people").textContent.includes(name), name);
            await host.click("#ahead");
            await until("host seek", () => host.evaluate(() => document.querySelector("video").currentTime > 9));
        }
        await guest.goto(link);
        if (crossServer) {
            await guest.click("#manageSources");
            await guest.click("#configurePlex");
            await guest.click("#linkPlex");
            await guest.waitForSelector("#search");
            await guest.click("#closePlex");
            await guest.click("#closeSources");
        }
        await guest.fill("#name", "Second");
        await guest.click("#connect");
        await guest.waitForFunction(name => document.querySelector("#people").textContent.includes(name), name);
        if (!crossServer) {
            await guest.getByRole("button", { name: "Find on Plex" }).click();
            await guest.click("#linkPlex");
        }
        await guest.waitForSelector("#toggle:enabled", { timeout: 15000 });
        if (slowLocal) {
            console.log("Plex LAN fallback (ms)", fallbackMs);
            assert(fallbackMs < 3000, "healthy Plex connection waited for the unreachable LAN timeout");
            assert.equal(staleRequests.length, 1, "retry the working origin first for subsequent requests");
        }
        assert(lookups.some(q => q.file === name && q.type === "4"));
        assert.equal(await guest.innerText("#title"), "Episode 22");
        assert(!sent.some(frame => frame.includes("Episode 22")));
        if (legacy) {
            assert(lookups.some(q => q.size === String(bytes.length)));
            assert.equal(await guest.getAttribute("#title", "title"), "S01E02 [987].webm");
        } else {
            assert.equal(await guest.getAttribute("#title", "title"), name);
            await until("Plex joined at room time", () => guest.evaluate(() => document.querySelector("video").currentTime > 9));
            assert.equal(await host.locator("#items button").count(), 1);
            await guest.click("#toggle");
            await guest.waitForFunction(() => window.level?.() > 0.05);
            await guest.click("#toggle");
            await guest.waitForFunction(() => document.querySelector("video").paused && window.level() === 0);
            console.log("Plex E-AC-3 audio played over a credentialed media URL at the room position.");
        }
        assert(!/playlistChange|playlistIndex|account-secret|server-secret|plex\.direct|\/private\//.test(sent.join("")));
        if (crossServer) {
            assert.equal(await guest.innerText("#usingSource"), "Plex");
            assert.equal(await host.innerText("#usingSource"), "Plex");
            console.log("Two different Plex libraries matched automatically on join.");
            return;
        }
        console.log("Local file to Plex passed", scenario);
        if (!legacy) {
            scenario = "ambiguous";
            await guest.click("#sourceBar .plex");
            await guest.click("#unlink");
            await guest.click("#closePlex");
            await guest.getByRole("button", { name: "Find on Plex" }).click();
            let release;
            holdMatch = new Promise(resolve => { release = resolve; });
            try {
                const started = lookups.length;
                await guest.click("#linkPlex");
                await until("automatic Plex lookup", () => lookups.slice(started).some(row => row.file === name && row.type === "4"));
                await guest.fill("#query", "Manual");
                await guest.press("#query", "Enter");
                await guest.getByText("Manual search result").waitFor();
            } finally {
                release();
                holdMatch = null;
            }
            await guest.waitForFunction(() => document.querySelector("#sourceHint").textContent.includes("Choose the matching version"));
            assert.deepEqual(await guest.locator("#results button").allTextContents(), ["Manual search result"],
                "a late automatic lookup replaced a manual Plex search");
            await guest.click("#closePlex");
            await guest.getByRole("button", { name: "Find on Plex" }).click();
            await guest.locator("#results button").nth(1).waitFor();
            assert(await guest.locator("#video").isHidden());
            await guest.getByRole("button", { name: /Episode 22/ }).click();
            await guest.waitForSelector("#toggle:enabled");
            assert(!sent.some(frame => frame.includes("playlistChange")));
            console.log("Plex required a choice between equally good matches.");
        }
    } finally {
        await guest.close();
        if (legacy) host.destroy();
        else await host.close();
    }
}

async function plexFixture(url, tcp) {
    // Seed the initial playlist over the real desktop protocol. Plex itself is
    // intercepted entirely inside an isolated test browser context.
    const host = net.createConnection(tcp, "127.0.0.1");
    try {
        await once(host, "connect");
        const lines = createInterface({ input: host });
        const send = message => host.write(JSON.stringify(message) + "\n");
        let selected = false, shared;
        lines.on("line", line => {
            const message = JSON.parse(line);
            if (message.Set?.playlistChange) shared = message.Set.playlistChange;
            if (message.Hello) send({ Set: {
                playlistChange: { files: ["Example.webm"], sorottePlexPlaylistUris: ["plex://unitserver/metadata/321?file=Example.webm"] },
                playlistIndex: { index: 0 },
            } });
            if (message.Set?.playlistIndex?.index === 0) selected = true;
        });
        send({ Hello: { username: "Owner", room: { name: "Library" }, version: "1.7.5",
            features: { sharedPlaylists: true, sorottePlexPlaylistUris: true } } });
        await until("room playlist", () => selected);

        const page = await newPage();
        page.setDefaultTimeout(8500);
        const sent = [];
        const requests = [];
        const server = "https://fixture.plex.direct:32400";
        const size = fs.statSync(video).size;
        page.on("websocket", ws => ws.on("framesent", ({ payload }) => sent.push(payload)));
        page.on("pageerror", e => errors.push(e.message));
        const plexResponse = async route => {
            const req = route.request();
            const u = new URL(req.url());
            const headers = { "Access-Control-Allow-Origin": "*", "Access-Control-Allow-Headers": "*",
                "Access-Control-Allow-Methods": "GET, POST, OPTIONS" };
            if (req.method() === "OPTIONS") return route.fulfill({ status: 204, headers });
            requests.push(u.pathname);
            const respond = json => route.fulfill({ headers, json });
            if (u.origin === "https://plex.tv") {
                if (u.pathname === "/api/v2/pins") return respond({ id: 31, code: "test-code" });
                if (u.pathname === "/api/v2/pins/31") return respond({ authToken: "account-secret" });
                if (u.pathname === "/api/v2/resources" && req.headers()["x-plex-token"] === "account-secret") {
                    return respond([{ provides: "server", clientIdentifier: "unitserver", accessToken: "server-secret",
                        name: "Test server", connections: [{ uri: "https://untrusted.invalid" }, { uri: server }] }]);
                }
            }
            if (u.origin === server) {
                if (/^\/library\/parts\/[23]\/stream\.webm$/.test(u.pathname) && u.searchParams.get("X-Plex-Token") === "server-secret") {
                    const bytes = fs.readFileSync(video);
                    return route.fulfill({ headers: { ...headers, "Accept-Ranges": "bytes",
                        "Content-Range": "bytes 0-" + (bytes.length - 1) + "/" + bytes.length },
                        status: 206, contentType: "video/webm", body: bytes });
                }
                if (req.headers()["x-plex-token"] === "server-secret") {
                    if (u.pathname === "/hubs/search") return respond({ MediaContainer: { Hub: [
                        { Metadata: [{ title: "A movie", ratingKey: "321", type: "movie" },
                            { title: "Long season", ratingKey: "455", type: "season" }] }] } });
                    if (u.pathname === "/library/metadata/455/children") return respond({ MediaContainer: {
                        Metadata: Array.from({ length: 101 }, (_, index) => ({
                            title: "Episode " + (index + 1), type: "episode", ratingKey: index === 100 ? "456" : String(1000 + index),
                        })),
                    } });
                    if (u.pathname === "/library/metadata/321") return respond({ MediaContainer: { Metadata: [
                        { title: "Named movie", Media: [{ Part: [{ file: "/private/Example.webm", key: "/library/parts/2/stream.webm", size }] }] }] } });
                    if (u.pathname === "/library/metadata/456") return respond({ MediaContainer: { Metadata: [
                        { Media: [{ Part: [{ file: "/private/Sequel.webm", key: "/library/parts/3/stream.webm", size }] }] }] } });
                }
            }
            errors.push("Unexpected request for " + u.pathname);
            return route.abort();
        };
        await page.route("https://**/*", plexResponse);
        await page.goto(url + "/#room=Library");
        await page.fill("#name", "Viewer");
        await page.click("#connect");
        await page.waitForSelector('#items button[aria-current="true"]');
        await page.click("#items button");
        await page.click("#linkPlex");
        await page.waitForSelector("#toggle:enabled");
        await page.waitForFunction(() => document.querySelector("#people").textContent.includes("Example.webm"));
        assert(!sent.some(frame => frame.includes("playlistChange")));
        // A seek outside the buffered range may never emit seeked, canplay
        // or error. Keep the browser's first Plex decoder wedged until it
        // is replaced. The paused room must stay at the requested position.
        await page.evaluate(() => {
            const v = document.querySelector("#video");
            window.firstDecoder = v;
            v.addEventListener("seeking", () => {
                Object.defineProperties(v, {
                    seeking: { value: true }, readyState: { value: 1 },
                    buffered: { value: { length: 0 } },
                });
                v.dispatchEvent(new Event("waiting"));
            }, { once: true });
        });
        await page.click("#ahead");
        await page.waitForFunction(() => window.firstDecoder.currentTime > 9);
        await page.waitForFunction(() => {
            const v = document.querySelector("#video");
            return v !== window.firstDecoder && v.paused && !v.seeking && v.readyState >= 2 &&
                Math.abs(v.currentTime - 10) < 0.4;
        }, null, { timeout: 15500 });
        await page.waitForSelector("#localRecovery", { state: "hidden" });
        await page.click("#back");
        await page.waitForFunction(() => document.querySelector("#video").currentTime < 0.4);
        send({ Set: { playlistChange: { files: [] }, playlistIndex: { index: null } } });
        await page.waitForSelector("#playlist", { state: "hidden" });
        await page.waitForSelector("#video", { state: "hidden" });
        await page.click("#empty .plex");
        await page.fill("#query", "movie");
        await page.press("#query", "Enter");
        await page.getByText("A movie").click();
        await page.waitForSelector('#items button[aria-current="true"]');
        await until("Plex selection received by desktop", () =>
            shared?.sorottePlexPlaylistUris?.[0]?.startsWith("plex://unitserver/metadata/321?file=Example.webm&size="));
        const reference = shared.sorottePlexPlaylistUris[0];
        await page.setInputFiles("#moreFiles", video);
        await until("append preserves Plex identifier", () => shared.files.length === 2);
        assert.deepEqual(shared.sorottePlexPlaylistUris, [reference, null]);
        await page.click("#addPlex");
        await page.fill("#query", "season");
        await page.press("#query", "Enter");
        await page.getByText("Long season").click();
        const results = page.locator("#results");
        await results.getByText("Episode 100", { exact: true }).waitFor();
        const last = results.getByText("Episode 101", { exact: true });
        const next = results.getByText("Next page", { exact: true });
        assert.equal(await last.count(), 0);
        assert.equal(await next.count(), 1, "Plex returned 101 episodes but the final episode is unreachable");
        await next.click();
        await last.waitFor();
        assert.match(await page.innerText("#plexStatus"), /Page 2 of 2/);
        assert.equal(await next.count(), 0);
        await results.getByText("Previous page", { exact: true }).click();
        await results.getByText("Episode 1", { exact: true }).waitFor();
        await next.click();
        await last.click();
        assert.equal(requests.filter(path => path === "/library/metadata/455/children").length, 1);
        await until("append Plex to mixed playlist", () => shared.files.length === 3);
        assert.equal(shared.sorottePlexPlaylistUris[0], reference);
        assert.match(shared.sorottePlexPlaylistUris[2], /^plex:\/\/unitserver\/metadata\/456\?/);
        assert.equal(await page.innerText("#title"), "Named movie");
        assert.equal(await page.getAttribute("#title", "title"), "Example.webm");
        assert(!sent.some(frame => frame.includes("Named movie")));
        const late = await newPage();
        late.setDefaultTimeout(8500);
        const guestFrames = [], guestRequests = [];
        late.on("pageerror", error => errors.push(error.message));
        late.on("websocket", ws => ws.on("framesent", ({ payload }) => guestFrames.push(payload)));
        await late.route("https://**/*", route => {
            guestRequests.push(new URL(route.request().url()).pathname);
            return plexResponse(route);
        });
        await late.goto(page.url());
        // Configure both providers before joining. Only one file in this
        // nested folder matches a Plex entry. The other is a local entry.
        const library = path.join(output, "Private folder");
        fs.mkdirSync(path.join(library, "Season 1"), { recursive: true });
        for (const file of ["Example.webm", "test.webm", "Unrelated.webm"]) {
            fs.copyFileSync(video, path.join(library, "Season 1", file));
        }
        await late.click("#manageSources");
        await late.click("#configurePlex");
        await late.click("#linkPlex");
        await late.waitForSelector("#search");
        guestRequests.length = 0;
        await late.reload();
        await late.click("#manageSources");
        await late.locator("#serverInfo").filter({ hasText: "Test server" }).waitFor();
        assert(!guestRequests.includes("/api/v2/pins"));
        await late.uncheck("#rememberFolder");
        await dropFolder(late, library);
        await late.getByText("3 videos", { exact: false }).waitFor();
        await late.click("#closeSources");
        await page.click("#ahead");
        await page.waitForFunction(() => document.querySelector("video").currentTime > 9);
        await late.click("#connect");
        await late.waitForSelector('#items button[aria-current="true"]');
        assert.deepEqual(await late.locator("#items button").allTextContents(),
            ["1. Example.webm · Plex", "2. test.webm", "3. Sequel.webm · Plex"]);
        await late.waitForSelector("#toggle:enabled");
        await late.waitForFunction(() => document.querySelector("video").currentTime > 9);
        assert.match(await late.innerText("#usingSource"), /^Local · Private folder/);
        assert.equal(await late.innerText("#title"), "Example.webm");
        await page.locator("#items button").nth(1).click();
        await late.waitForFunction(() => document.querySelector("#title").textContent === "test.webm" &&
            !document.querySelector("#toggle").disabled);
        assert.match(await late.innerText("#usingSource"), /^Local ·/);
        assert(!guestRequests.some(path => path.startsWith("/library/")));
        await page.locator("#items button").nth(2).click();
        await late.waitForFunction(() => document.querySelector("#title").textContent === "Sequel.webm" &&
            !document.querySelector("#toggle").disabled);
        assert.equal(await late.innerText("#usingSource"), "Plex");
        assert(guestRequests.includes("/library/metadata/456"));
        assert(!/playlistChange|playlistIndex|Unrelated|Private folder|account-secret|server-secret|plex\.direct/.test(guestFrames.join("")));
        console.log("A late join matched Plex to a nested local folder at room time, followed a local row, then fell back to Plex.");
        await late.close();
        // Use a deterministic HLS adapter to exercise Plex's session
        // lifecycle without a personal server or proprietary video codec.
        const conversions = [], stops = [];
        await page.route("**/hls.js", route => route.fulfill({ contentType: "application/javascript", body: `
            window.Hls = class {
                static isSupported() { return true; }
                static Events = { ERROR: "error" };
                on() {}
                loadSource(url) { this.url = url; }
                attachMedia(v) { v.src = window.convertedClip; }
                destroy() {}
            };` }));
        await page.evaluate(b64 => {
            const bytes = Uint8Array.from(atob(b64), c => c.charCodeAt(0));
            window.convertedClip = URL.createObjectURL(new Blob([bytes], {type:"video/webm"}));
        }, fs.readFileSync(video).toString("base64"));
        await page.route(server + "/video/:/transcode/universal/**", route => {
            const address = new URL(route.request().url());
            const sessions = address.pathname.endsWith("/stop") ? stops : conversions;
            sessions.push(address.searchParams.get("session"));
            return route.fulfill({headers:{"Access-Control-Allow-Origin":"*"},json:{MediaContainer:{generalDecisionCode:1000}}});
        });
        await page.selectOption("#plexQuality", "720");
        await page.waitForFunction(() => document.querySelector("#video").src.startsWith("blob:") &&
            !document.querySelector("#toggle").disabled);
        await page.click("#toggle");
        await page.waitForFunction(() => document.querySelector("#video").currentTime > 0.5);
        await page.evaluate(() => {
            const v = window.frozenDecoder = document.querySelector("#video");
            const frozen = v.currentTime;
            Object.defineProperty(v, "currentTime", { get: () => frozen, set() {} });
        });
        await page.waitForFunction(() => {
            const v = document.querySelector("#video");
            return v !== window.frozenDecoder && !v.paused && v.currentTime > 6;
        }, null, {timeout:17000});
        await page.click("#toggle");
        await page.waitForFunction(() => document.querySelector("#video").paused);
        assert.equal(new Set(conversions).size, 2);
        assert.deepEqual(stops, [conversions[0]]);
        console.log("Plex conversion recovered at the moving room clock with a fresh session.");
        await page.click("#sourceBar .plex");
        await page.click("#unlink");
        await page.waitForSelector("#video", { state: "hidden" });
        await page.close();
        assert(requests.includes("/library/parts/2/stream.webm"));
        assert(!/account-secret|server-secret|plex\.direct|\/private\//.test(sent.join("")));
        console.log("Plex fixture passed: desktop and browser playlists, late join, PIN, Direct Play and private credentials.");
    } finally {
        host.destroy();
    }
}

async function watchAudio(page) {
    await page.addInitScript(() => {
        // Exercise the fallback even on machines with a system Dolby decoder.
        const native = HTMLMediaElement.prototype.canPlayType;
        HTMLMediaElement.prototype.canPlayType = function(type) {
            return /[ae]c-3/.test(type) ? "" : native.call(this, type);
        };
        const connect = AudioNode.prototype.connect;
        AudioNode.prototype.connect = function(dest, ...args) {
            if (dest === this.context.destination && this instanceof GainNode) {
                const meter = this.context.createAnalyser();
                connect.call(this, meter);
                const samples = new Float32Array(meter.fftSize);
                window.tone = () => {
                    const bins = new Float32Array(meter.frequencyBinCount);
                    meter.getFloatFrequencyData(bins);
                    return bins.indexOf(Math.max(...bins)) * this.context.sampleRate / meter.fftSize;
                };
                window.level = () => {
                    meter.getFloatTimeDomainData(samples);
                    return Math.max(...samples);
                };
            }
            return connect.call(this, dest, ...args);
        };
    });
}

function makeAudio(codec = "eac3", avc = false) {
    execFileSync(process.env.FFMPEG || "ffmpeg", ["-loglevel", "error", "-i", video, "-f", "lavfi",
        "-i", "sine=frequency=440:sample_rate=48000", "-t", "20", "-c:v", avc ? "libx264" : "copy", "-c:a", codec,
        "-ac", "2", codec === "ac3" ? ac3 : mkv], { windowsHide: true });
}

async function retryAudioFixture(url) {
    const failed = [];
    for (const asset of ["mediabunny.js", "ac3.js"]) {
        const page = await newPage();
        page.setDefaultTimeout(7000);
        let requests = 0;
        await page.route("**/" + asset, route => ++requests === 1 ? route.abort() : route.continue());
        await page.goto(url);
        for (const attempt of [1, 2]) {
            await page.fill("#room", "Audio-" + asset + attempt);
            await page.click("#connect");
            await page.waitForSelector("#session");
            await waitForFilePicker(page);
            await page.setInputFiles("#file", mkv);
            await page.waitForFunction(() => document.querySelector("#audioStatus").textContent);
            const status = await page.innerText("#audioStatus");
            if (attempt === 1) assert.match(status, /browser audio/i);
            else if (requests !== 2 || !status.includes("E-AC-3")) failed.push({ asset, requests, status });
            await page.click("#leave");
        }
        await page.close();
    }
    assert.deepEqual(failed, [], "a failed audio script must not silence the next file");
}

async function trackFixture(url) {
    const file = path.join(output, "tracks.mkv");
    const sub = path.join(output, "private-captions.srt");
    fs.writeFileSync(sub, "1\n00:00:00,000 --> 00:00:04,000\nPrivate subtitles\n");
    execFileSync(process.env.FFMPEG || "ffmpeg", ["-loglevel", "error", "-i", video, "-f", "lavfi",
        "-i", "sine=frequency=440:sample_rate=48000", "-f", "lavfi", "-i", "sine=frequency=880:sample_rate=48000",
        "-i", sub, "-t", "8", "-map","0:v", "-map","1:a","-map","2:a","-map","1:a","-map","3:s","-map","3:s",
        "-c:v","copy","-c:a","eac3","-ac","2","-metadata:s:a:0","language=jpn","-metadata:s:a:1","language=eng",
        "-metadata:s:a:2","language=eng","-metadata:s:a:2","title=Commentary",
        "-metadata:s:s:0","language=eng","-metadata:s:s:1","language=eng","-metadata:s:s:1","title=SDH",
        "-disposition:a:0","0","-disposition:a:1","default",
        "-metadata","title=The Clockmaker","-c:s","srt",file], { windowsHide: true });
    const page = await newPage(), sent = [];
    await watchAudio(page);
    page.setDefaultTimeout(7000);
    page.on("websocket", ws => ws.on("framesent", ({ payload }) => sent.push(payload)));
    await page.goto(url + "/#room=Tracks");
    await page.click("#connect");
    await page.waitForSelector("#session");
    await waitForFilePicker(page);
    await page.setInputFiles("#file", file);
    await page.waitForSelector("#audioTrack:enabled");
    await page.waitForFunction(() => document.querySelector("#subtitleTrack").options.length > 1);
    assert.equal(await page.inputValue("#subtitleTrack"), "1", "English subtitles are on by default");
    assert.equal(await page.inputValue("#audioTrack"), "0");
    await page.locator("#title").getByText("The Clockmaker").waitFor();
    assert.equal(await page.getAttribute("#title", "title"), "tracks.mkv");
    assert(!sent.some(frame => frame.includes("The Clockmaker")));
    await page.selectOption("#audioTrack", "1");
    await page.selectOption("#subtitleTrack", "1");
    const showing = () => page.evaluate(() => Array.from(document.querySelector("video").textTracks)
        .filter(t => t.mode === "showing" && t.cues?.[0]?.text === "Private subtitles").length);
    await until("embedded MKV captions", async () => await showing() === 1);
    await page.selectOption("#audioTrack", "2");
    await page.selectOption("#subtitleTrack", "2");
    const original = await page.locator("video").elementHandle();
    await page.fill("#message", "/select 1");
    await page.press("#message", "Enter");
    await original.waitForElementState("hidden");
    await page.waitForSelector("#audioTrack:enabled");
    await page.waitForFunction(() => document.querySelector("#subtitleTrack").options.length === 3);
    assert.deepEqual([await page.inputValue("#audioTrack"), await page.inputValue("#subtitleTrack")],
        ["2", "2"], "restarting the same video keeps commentary and SDH over other English tracks");
    await until("replayed MKV captions", async () => await showing() === 1);
    await page.selectOption("#audioTrack", "1");
    await page.setInputFiles("#subtitleFile", sub);
    await page.waitForFunction(() => document.querySelector("#subtitleTrack").selectedOptions[0].textContent.endsWith(".srt"));
    assert.equal(await showing(), 1);
    await page.selectOption("#subtitleTrack", "");
    assert.equal(await showing(), 0);
    const ass = path.join(output, "private-captions.ass");
    execFileSync(process.env.FFMPEG || "ffmpeg", ["-loglevel", "error", "-i", sub, ass], { windowsHide: true });
    await page.route("**/subtitles-octopus.js", route => route.abort(), { times: 1 });
    await page.setInputFiles("#subtitleFile", ass);
    await page.waitForFunction(() => document.querySelector("#notice").textContent.includes("plain text"));
    assert.equal(await showing(), 1);
    const retry = await page.inputValue("#subtitleTrack");
    await page.selectOption("#subtitleTrack", "");
    await page.selectOption("#subtitleTrack", retry);
    await page.waitForSelector(".libassjs-canvas-parent canvas", { state:"attached" });
    await page.click("#toggle:enabled");
    const hasStyledCaption = () => {
        const canvas = document.querySelector(".libassjs-canvas-parent canvas");
        return canvas?.width && canvas.getContext("2d").getImageData(0, 0, canvas.width, canvas.height)
            .data.some((byte, i) => i % 4 === 3 && byte > 100);
    };
    await page.waitForFunction(hasStyledCaption);
    // Mobile browser chrome can resize the window without changing the video.
    // The current cue should stay visible even when libass has no new frame.
    await page.evaluate(() => window.dispatchEvent(new Event("resize")));
    await page.waitForFunction(() => document.querySelector("video").currentTime >= 0.5);
    assert(await page.evaluate(hasStyledCaption), "resize erased an active styled caption");
    const canvas = page.locator(".libassjs-canvas-parent canvas");
    const originalWidth = await canvas.evaluate(c => c.width);
    await page.setViewportSize({ width: 844, height: 390 });
    await page.waitForFunction(width => document.querySelector(".libassjs-canvas-parent canvas").width !== width,
        originalWidth);
    await page.waitForFunction(hasStyledCaption);
    assert(await page.evaluate(() => document.querySelector("video").currentTime < 4));
    await page.setViewportSize({ width: 1280, height: 720 });
    await page.selectOption("#subtitleTrack", "");
    assert.equal(await page.locator(".libassjs-canvas-parent").count(), 0);
    await page.waitForFunction(() => window.level?.() > 0.05).catch(async error => {
        console.log("Audio status", await page.innerText("#audioStatus"), await page.innerText("#audioTrack"));
        throw error;
    });
    await page.waitForFunction(() => Math.abs(window.tone() - 880) < 25);
    await page.selectOption("#audioTrack", "0");
    await page.waitForFunction(() => Math.abs(window.tone() - 440) < 25);
    // A browser may reject a new audio context or lose its output after
    // decoding starts. Playback observations and a later retry must still work.
    const audioErrors = [];
    page.on("pageerror", error => audioErrors.push(error.message));
    await page.evaluate(() => {
        const Context = window.AudioContext;
        window.AudioContext = class extends Context {
            constructor() {
                window.AudioContext = Context;
                throw new DOMException("No audio output", "NotSupportedError");
            }
        };
    });
    await page.selectOption("#audioTrack", "1");
    await page.waitForFunction(() => /browser audio/i.test(document.querySelector("#audioStatus").textContent));
    await page.locator("video").dispatchEvent("ratechange");
    await page.evaluate(() => {
        const create = AudioContext.prototype.createBufferSource;
        AudioContext.prototype.createBufferSource = function () {
            AudioContext.prototype.createBufferSource = create;
            throw new DOMException("Output lost", "InvalidStateError");
        };
    });
    await page.selectOption("#audioTrack", "2");
    await page.waitForFunction(() => /couldn.t decode/i.test(document.querySelector("#audioStatus").textContent));
    assert.deepEqual([audioErrors, await page.inputValue("#audioTrack"), await page.locator("video").evaluate(v => v.muted)],
        [[], "1", false], "audio fallback should release the decoder and show the file's default English track");
    await page.selectOption("#audioTrack", "1");
    await page.waitForFunction(() => Math.abs(window.tone() - 880) < 25);
    // A one-object PGS display set followed by a clear frame.
    const packets = [
        [0x16, 1,64,0,180,16,0,0,128,0,0,1,0,0,0,0,0,8,0,8],
        [0x17, 1,0,0,8,0,8,0,2,0,2],
        [0x14, 0,0,1,235,128,128,255],
        [0x15, 0,0,0,192,0,0,12,0,2,0,2,1,1,0,0,1,1,0,0],
        [0x80],
        [0x16, 1,64,0,180,16,0,1,0,0,0,0],
        [0x80],
    ];
    const sup = Buffer.concat(packets.map(([type, ...bytes], i) => {
        const header = Buffer.alloc(13);
        header.write("PG");
        header.writeUInt32BE(i < 5 ? 0 : 720000, 2);
        header[10] = type;
        header.writeUInt16BE(bytes.length, 11);
        return Buffer.concat([header, Buffer.from(bytes)]);
    }));
    await page.setInputFiles("#subtitleFile", { name: "private-captions.sup", mimeType: "application/octet-stream", buffer: sup });
    await page.waitForSelector("canvas.pgs");
    await page.waitForFunction(() => {
        const copy = document.createElement("canvas");
        copy.width = 320; copy.height = 180;
        const ctx = copy.getContext("2d");
        ctx.drawImage(document.querySelector("canvas.pgs"), 0, 0, 320, 180);
        return ctx.getImageData(0,0,320,180).data.some((b, i) => i % 4 === 3 && b > 0);
    });
    await page.selectOption("#subtitleTrack", "");
    assert.equal(await page.locator("canvas.pgs").count(), 0);
    await page.selectOption("#audioTrack", "2");
    await page.selectOption("#subtitleTrack", "2");
    await page.setInputFiles("#file", { name: "Another.mkv", mimeType: "video/x-matroska", buffer: fs.readFileSync(file) });
    await page.waitForSelector("#audioTrack:enabled");
    await page.waitForFunction(() => document.querySelector("#subtitleTrack").options.length === 3);
    assert.deepEqual([await page.inputValue("#audioTrack"), await page.inputValue("#subtitleTrack")],
        ["1", "1"], "another copy inherits only the preferred languages");
    assert(!/private-captions|Private subtitles/.test(sent.join("")));

    // Enable captions after a seek, with more than ten seconds of other clusters
    // between the start of a long credit and the playhead.
    const credits = path.join(output, "credits.mkv");
    fs.writeFileSync(sub, "1\n00:00:00,000 --> 00:00:24,000\nLong credit\n\n2\n00:00:25,000 --> 00:00:27,000\nNext line\n");
    execFileSync(process.env.FFMPEG || "ffmpeg", ["-loglevel", "error", "-f", "lavfi",
        "-i", "color=size=160x90:rate=5:duration=28", "-i", sub, "-c:v", "libvpx", "-deadline", "realtime",
        "-g", "5", "-c:s", "srt", "-cluster_time_limit", "1000", credits], { windowsHide: true });
    await page.setInputFiles("#file", credits);
    await page.waitForFunction(() => document.querySelector("#subtitleTrack").options.length === 2 &&
        document.querySelector("video").duration >= 27);
    assert.equal(await page.inputValue("#subtitleTrack"), "");
    await page.fill("#message", "/seek 18");
    await page.press("#message", "Enter");
    await page.waitForFunction(() => Math.abs(document.querySelector("video").currentTime - 18) < 1);
    await page.selectOption("#subtitleTrack", "1");
    await page.waitForFunction(() => Array.from(document.querySelector("video").textTracks)
        .some(t => t.mode === "showing" && Array.from(t.cues || []).some(c => c.text === "Next line")));
    assert.deepEqual(await page.locator("video").evaluate(v => Array.from(v.textTracks)
        .filter(t => t.mode === "showing").flatMap(t => Array.from(t.activeCues || [], c => c.text))),
        ["Long credit"], "switching on MKV subtitles after a seek lost the active cue");
    await page.close();
    console.log("Alternate audio, embedded and private external subtitles passed.");
}

// The session appears before the first roster. A file chosen without a
// confirmed roster is intentionally restricted to local playback.
async function waitForFilePicker(page) {
    await page.waitForSelector("#choose:enabled, #replace:enabled", { state: "attached" });
}

async function audioFixture(url, label = "E-AC-3") {
    const page = await newPage();
    page.setDefaultTimeout(7000);
    page.on("pageerror", error => errors.push(error.message));
    await watchAudio(page);
    await page.goto(url + "/#room=Sound" + label);
    await page.click("#connect");
    await page.waitForSelector("#session");
    await waitForFilePicker(page);
    await page.setInputFiles("#file", label === "AC-3" ? ac3 : mkv);
    await page.click("#toggle:enabled");
    await page.waitForFunction(() => window.level?.() > 0.05).catch(async error => {
        console.log("Audio status", await page.innerText("#audioStatus"), await page.innerText("#audioTrack"));
        throw error;
    });
    assert.equal(await page.innerText("#audioStatus"), label + " audio");
    await page.click("#mute");
    await page.waitForFunction(() => window.level() === 0);
    await page.click("#mute");
    await page.click("#ahead");
    await page.waitForFunction(() => document.querySelector("video").currentTime > 9 && window.level() > 0.05);
    await page.click("#toggle");
    await page.waitForFunction(() => document.querySelector("video").paused && window.level() === 0);
    await page.setInputFiles("#file", video);
    await page.waitForFunction(() => document.querySelector("#audioStatus").textContent === "" &&
        !document.querySelector("video").muted);
    await page.close();
    console.log(label, "signal, mute, seek, pause and return to native sound passed.");
}

function disconnectable(page) {
    return page.addInitScript(() => {
        window.WebSocket = class extends WebSocket {
            constructor(...args) {
                super(...args);
                window.disconnectRoom = () => this.close();
            }
        };
    });
}

async function checkScrubRelease(page) {
    try {
        await waitForFilePicker(page);
        await page.setInputFiles("#file", video);
        // Releasing back at the original position may produce input without change.
        const seekbar = page.locator("#position");
        await page.waitForFunction(() => document.querySelector("#position:enabled")?.max > 49);
        const rect = await seekbar.boundingBox();
        const point = fraction => page.mouse.move(rect.x + rect.width * fraction, rect.y + rect.height / 2);
        await point(0.005);
        await page.mouse.down();
        await point(0.7);
        assert(Number(await seekbar.inputValue()) > 28);
        await point(0.005);
        await page.mouse.up();
        assert.equal(Number(await seekbar.inputValue()), 0);
        await page.click("#ahead");
        await page.waitForFunction(() => Math.abs(document.querySelector("video").currentTime - 10) < 1);
        await until("slider to follow playback after a drag returns to zero", async () =>
            Number(await seekbar.inputValue()) === 10, 2500);
        await page.mouse.click(rect.x + rect.width / 2, rect.y + rect.height / 2);
        await page.waitForFunction(() => Math.abs(document.querySelector("video").currentTime - 25) < 1);
    } finally {
        await page.close();
    }
}

async function checkBufferingReports(host) {
    await until("only the host remains", async () => await host.locator("#people li").count() === 1);
    await host.click("#settingsButton");
    await host.selectOption("#buffering", "pauseAnyEligible");
    await host.click("#preferences .primary");
    const reports = [];
    host.sockets[0].on("framesent", ({ payload }) => {
        const report = JSON.parse(payload).State?.sorottePlaybackBarrierV1?.transport;
        if (report) reports.push(report);
    });
    await host.setInputFiles("#file", video);
    await until("active room buffering policy", () => reports.some(r => !r.buffering));
    await host.click("#ready");
    await host.waitForSelector('#ready[aria-pressed="true"]');
    await host.click("#toggle");
    await host.waitForFunction(() => document.querySelector("video").currentTime > 0.5);
    // A background tab can go a full second between polls. Check both
    // edges before the next timer has a chance to run.
    const transitions = await host.evaluate(() => {
        const player = document.querySelector("video");
        const send = WebSocket.prototype.send;
        const states = [];
        WebSocket.prototype.send = function (data) {
            const report = JSON.parse(data).State?.sorottePlaybackBarrierV1?.transport;
            if (report) states.push(report.buffering);
            return send.call(this, data);
        };
        try {
            player.dispatchEvent(new Event("waiting"));
            player.dispatchEvent(new Event("playing"));
            return states;
        } finally {
            WebSocket.prototype.send = send;
        }
    });
    assert.deepEqual(transitions, [true, false], "a recovered viewer must not leave a stale room pause pending");

    // A late waiting notification can arrive after the decoder has
    // recovered, without another canplay or playing event to clear it.
    await until("previous buffering report cleared", () =>
        reports.some(r => r.buffering) && reports.at(-1)?.buffering === false);
    reports.length = 0;
    const pauses = [];
    host.sockets[0].on("framereceived", ({ payload }) => {
        const state = JSON.parse(payload).State?.playstate;
        if (state?.paused) pauses.push(state);
    });
    const from = await host.evaluate(() => {
        const v = document.querySelector("video");
        v.dispatchEvent(new Event("waiting"));
        return v.currentTime;
    });
    await host.waitForFunction(from => {
        const v = document.querySelector("video");
        return v.paused || v.currentTime > from + 1.5;
    }, from);
    assert.equal(await host.evaluate(() => document.querySelector("video").paused), false);
    assert.deepEqual(pauses, [], "advancing video must not trigger a room pause");
    assert(reports.some(r => r.buffering) && reports.at(-1)?.buffering === false,
        "a fresh advancing sample clears a stale wait");
}

async function lagGuest(guest) {
    assert(await guest.isDisabled("#position") && await guest.isDisabled("#ahead"));
    // Simulate a lagging decoder whose seekable window hasn't returned
    // when playback resumes. The normal room controls must stay locked.
    await guest.evaluate(async () => {
        const v = document.querySelector("video");
        const landed = new Promise(resolve => v.addEventListener("seeked", resolve, { once: true }));
        v.currentTime -= 1.6;
        await landed;
        Object.defineProperty(v, "seekable", { configurable: true, value: { length: 0 } });
        v.dispatchEvent(new Event("waiting"));
        v.dispatchEvent(new Event("playing"));
    });
    await guest.waitForSelector("#localRecovery");
    assert(await guest.isHidden("#rejoinPlayback"));
    await guest.evaluate(() => { delete document.querySelector("video").seekable; });
    await guest.waitForSelector("#rejoinPlayback:enabled");
}

async function checkGuestRecovery(host, guest) {
    const controls = [];
    guest.sockets[0].on("framesent", ({ payload }) => {
        const state = JSON.parse(payload).State?.playstate;
        if (state) controls.push(state);
    });
    await guest.click("#settingsButton");
    await guest.selectOption("#recovery", "closest");
    await guest.fill("#offset", "0.5");
    await guest.click("#preferences .primary");
    await guest.setInputFiles("#file", video);
    await guest.waitForFunction(() => document.querySelector("video").currentTime > 3);
    await lagGuest(guest);
    await guest.screenshot({ path: path.join(output, "viewer-recovery.png") });
    await guest.click("#rejoinPlayback");
    const time = p => p.evaluate(() => document.querySelector("video").currentTime);
    // Host offset is +0.125 s, viewer offset is +0.5 s.
    await until("guest follows the room with its own offset", async () =>
        Math.abs(await time(guest) - await time(host) - (0.5 - 0.125)) < 0.2);
    await guest.waitForSelector("#localRecovery", { state: "hidden" });
    assert(await guest.isDisabled("#position") && await guest.isDisabled("#toggle"));

    // A controller's rewind can put this viewer before their first
    // frame. Waiting at zero is then correct for their personal offset.
    await guest.click("#settingsButton");
    await guest.fill("#offset", "-3");
    await guest.click("#preferences .primary");
    await until("viewer playing with a negative offset", async () =>
        await time(guest) > 2 && Math.abs(await time(host) - await time(guest) - 3.125) < 0.2);
    await lagGuest(guest);
    await host.click("#back");
    await guest.waitForFunction(() => {
        const v = document.querySelector("video");
        return v.paused && !v.seeking && v.currentTime === 0 &&
            document.querySelector("#status").textContent === "Waiting for offset";
    });
    assert(await guest.isHidden("#localRecovery"), "a correct first-frame hold clears the old warning");
    await guest.screenshot({ path: path.join(output, "viewer-offset-hold.png") });
    await guest.waitForFunction(() => document.querySelector("video").currentTime > 0.25);
    assert(await guest.isHidden("#localRecovery") && await guest.isDisabled("#position"));
    // A locked viewer must be able to replace a wedged local decoder,
    // even while seeking is unavailable. Only the local player changes.
    await guest.evaluate(() => {
        const v = window.wedged = document.querySelector("#video");
        Object.defineProperties(v, { seeking: {value:true}, readyState: {value:1} });
    });
    await guest.getByRole("button", { name:"Reload video" }).click();
    await guest.waitForFunction(() => {
        const v = document.querySelector("#video");
        return v !== window.wedged && !v.paused && !v.seeking && v.currentTime > 1;
    });
    assert(await guest.isDisabled("#position") && await guest.isDisabled("#toggle"));
    assert.deepEqual(controls, [], "rejoining must never send room playback commands");
}

async function viewingFixture(url) {
    const page = await newPage({ viewport: { width: 1280, height: 820 } });
    try {
        await page.goto(url + "/#room=Film%20night");
        await page.click("#connect:enabled");
        await page.waitForSelector("#session");
        await waitForFilePicker(page);
        await page.setInputFiles("#file", video);
        await page.waitForSelector("#toggle:enabled");
        assert.equal(await page.locator("#transport #ready").count(), 1);
        const width = async () => (await page.locator("#stage").boundingBox()).width;
        const normal = await width();
        await page.click("#theater");
        assert(await width() > normal && !await page.evaluate(() => !!document.fullscreenElement));
        await page.screenshot({ path: path.join(output, "theater.png") });
        assert(await page.isHidden("#roomTitle") && await page.isHidden("#invite"));
        await page.click("#sideView");
        assert(await width() > normal);
        assert.deepEqual(await page.locator("aside .section-title").evaluateAll(nodes =>
            nodes.map(n => (n.querySelector("h2") || n).textContent)), ["Chat", "In the room", "Room playlist"]);
        const sidebar = await page.locator("aside").boundingBox();
        const stage = await page.locator("#stage").boundingBox();
        assert(sidebar.x >= stage.x + stage.width && Math.abs(sidebar.y - stage.y) < 2);
        await page.screenshot({ path: path.join(output, "pinned.png") });
        await page.click("#theater");
        assert(await page.isVisible("#invite") && await page.isVisible("#roomTitle"));
        await page.click("#theater");
        assert.equal(await page.getAttribute("#sideView","aria-pressed"), "true");
        await page.click("#full");
        await page.waitForSelector("#stage:fullscreen.idle");
        await page.mouse.move(600, 230);
        assert(await page.locator("#stage").evaluate(stage => stage.classList.contains("idle")));
        await page.mouse.move(600, 810);
        await page.waitForSelector("#stage:fullscreen:not(.idle)");
        await page.click("#ready");
        await page.waitForSelector('#ready[aria-pressed="true"]');
        await page.click("#full");
        await page.waitForFunction(() => !document.fullscreenElement);
        assert.equal(await page.getAttribute("#theater", "aria-pressed"), "true");
        await page.click("#theater");
        assert.equal(await width(), normal);
        await page.click("#settingsButton");
        const settings = await page.locator("#settings").boundingBox();
        assert(settings.width > 980 && settings.width <= 1280);
        assert.equal(await page.inputValue("#audioLanguage"), "ja");
        assert.equal(await page.inputValue("#subtitleLanguage"), "en");
        assert.equal(await page.inputValue("#youtubeLanguage"), "en");
        assert.equal(await page.inputValue("#youtubeCaptions"), "en");
        await page.screenshot({ path: path.join(output, "settings.png") });
        await page.selectOption("#youtubeCaptions", "");
        await page.click("#preferences .primary");
        await page.click("#settingsButton");
        assert.equal(await page.inputValue("#youtubeCaptions"), "");
        assert.equal(await page.inputValue("#subtitleLanguage"), "en");
        await page.click("#closeSettings");
        await page.click("#leave");
        await page.goto(url + "/#room=Invite");
        await page.reload();
        await page.waitForSelector("#connect:enabled");
        assert.equal(await page.inputValue("#room"), "Invite");
        await page.locator("#recentRooms .roomChoice").filter({ hasText: "Film night" }).click();
        assert.equal(await page.inputValue("#room"), "Film night");
        await page.click("#connect");
        await page.click("#roomsButton:enabled");
        await page.fill("#switchName", "After show");
        await page.click("#switchForm button");
        await page.waitForFunction(() => document.querySelector("#roomTitle").textContent === "After show");
        await page.click("#roomsButton:enabled");
        await page.locator("#recentSwitch button").filter({ hasText: "Film night" }).click();
        await page.waitForFunction(() => document.querySelector("#roomTitle").textContent === "Film night");
        await page.click("#leave");
        assert.equal(await page.locator("#recentRooms .roomChoice").count(), 2);
        await page.click("#recentRooms .clearRooms");
        await page.reload();
        await page.waitForSelector("#connect:enabled");
        assert(await page.isHidden("#recentRooms"));
        await page.click("#settingsButton");
        await page.uncheck("#rememberRooms");
        await page.click("#preferences button.primary");
        await page.fill("#room", "Private");
        await page.click("#connect");
        await page.click("#leave");
        assert(await page.isHidden("#recentRooms"));
        assert.equal(await page.evaluate(() => localStorage.getItem("sorotte.recentRooms")), null);
    } finally {
        await page.close();
    }
}

async function sharedSettingsFixture(url) {
    const context = await browser.newContext({ serviceWorkers: "block" });
    try {
        await guard(context);
        const first = await context.newPage(), other = await context.newPage();
        context.setDefaultTimeout(6000);
        await disconnectable(first);
        await first.goto(url + "/#room=OldTab");
        await first.click("#settingsButton");
        await first.check("#history");
        await first.click("#preferences .primary");
        await first.click("#connect");
        await first.waitForSelector("#session");
        await waitForFilePicker(first);
        await first.setInputFiles("#file", video);
        await first.waitForSelector("#mute");
        const levels = () => first.evaluate(() => [
            document.querySelector("#volume").valueAsNumber, document.querySelector("video").volume,
        ]);
        const initialLevels = await levels();
        await first.fill("#volume", "0.25");
        assert.deepEqual(await levels(), [0.25, 0.25]);

        await first.click("#settingsButton");
        await first.fill("#seekStep", "12");
        await first.waitForFunction(() => {
            const video = document.querySelector("video");
            return video.paused && !video.seeking && video.readyState >= 2;
        });
        const sought = await first.locator("#preferences").evaluate(form => {
            form.requestSubmit();
            return document.querySelector("video").seeking;
        });
        assert.equal(sought, false, "changing the skip interval must not seek the current video");

        await other.goto(url);
        await other.click("#settingsButton");
        assert(await other.isChecked("#history"));
        await other.uncheck("#history");
        await other.click("#preferences .primary");

        const stored = () => other.evaluate(() => JSON.parse(localStorage.getItem("sorotte.playback")));
        assert.equal((await stored()).history, false);
        await first.click("#mute");
        const afterMute = (await stored()).history;
        await other.click("#settingsButton");
        await other.selectOption("#namePrivacy", "DoNotSend");
        await other.click("#preferences .primary");
        assert.equal((await stored()).namePrivacy, "DoNotSend");
        await first.fill("#message", "/offset 2");
        await first.press("#message", "Enter");
        await first.waitForFunction(() => Math.abs(document.querySelector("video").currentTime - 2) < 0.3);
        const afterOffset = (await stored()).namePrivacy;
        await first.click("#settingsButton");
        await first.fill("#seekStep", "13");
        await first.evaluate(() => window.disconnectRoom());
        await first.waitForSelector("#connection.offline");
        await first.waitForSelector("#connection:not(.offline)");
        assert.equal(await first.inputValue("#seekStep"), "13", "reconnecting discarded the open settings draft");
        assert.equal(await first.innerText("#ahead"), "+12s", "reconnecting applied an unsaved draft");
        assert.equal((await stored()).seekStep, "12");
        await other.click("#settingsButton");
        await other.selectOption("#sizePrivacy", "DoNotSend");
        await other.click("#preferences .primary");
        assert.equal((await stored()).sizePrivacy, "DoNotSend");
        await first.click("#preferences .primary");
        const saved = await stored();
        assert.deepEqual([afterMute, afterOffset, saved.sizePrivacy], [false, "DoNotSend", "DoNotSend"],
            "an older tab must not undo newer privacy choices");
        assert.deepEqual([saved.history, saved.namePrivacy], [false, "DoNotSend"]);
        assert.deepEqual([saved.muted, saved.offset, saved.seekStep], [true, "2", "13"]);
        await first.reload();
        await first.waitForSelector("#session");
        await waitForFilePicker(first);
        await first.setInputFiles("#file", video);
        await first.waitForSelector("#mute");
        assert.deepEqual([initialLevels, saved.volume, await levels()], [[1, 1], 0.25, [0.25, 0.25]],
            "the slider must reflect actual volume on first use and after reloading while muted");
    } finally { await context.close(); }
}

async function savedFolderFixture(url, context) {
    const page = await context.newPage();
    page.setDefaultTimeout(6000);
    await page.goto(url);
    // Real browser directory handles, without granting a headless test access
    // to a user's filesystem. Only the native picker interaction is replaced.
    await page.evaluate(async () => {
        const root = await navigator.storage.getDirectory();
        const shows = await root.getDirectoryHandle("Shows", { create: true });
        const season = await shows.getDirectoryHandle("Season", { create: true });
        await season.getFileHandle("One.mkv", { create: true });
        await season.getFileHandle("notes.txt", { create: true });
        const archive = await root.getDirectoryHandle("Archive", { create: true });
        await archive.getFileHandle("One.mkv", { create: true });
        const choices = [shows, archive];
        window.showDirectoryPicker = async () => choices.shift();
        // Make key order the reverse of the user's chosen source priority.
        const ids = ["z-first", "a-second"];
        crypto.randomUUID = () => ids.shift();
    });
    await page.click("#manageSources");
    await page.click("#addFolder");
    await page.locator("#folders").getByText("1 video").waitFor();
    await page.click("#addFolder");
    await page.locator("#folders li").nth(1).getByText("1 video").waitFor();
    // An existing file handle can return a different size between lookups,
    // for example when a download finishes without changing the filename.
    const matches = await page.evaluate(async () => {
        const { indexFile, localMatch } = await import("/folders.js");
        const { roomVideo } = await import("/plex-match.js");
        const dir = await navigator.storage.getDirectory();
        const root = { name: "Downloads", index: new Map() };
        const key = "plex://home/metadata/42?file=Episode.mkv&size=1200321&duration=123250";
        const target = roomVideo({ name: "Episode", key, plex: key }, []);
        async function resize(handle, length) {
            const writer = await handle.createWritable();
            await writer.truncate(length);
            await writer.close();
        }
        const a = await dir.getFileHandle("A.mkv", { create: true });
        const b = await dir.getFileHandle("B.mkv", { create: true });
        indexFile(root.index, a);
        indexFile(root.index, b);
        async function match() {
            const result = await localMatch(target, [root], undefined, () => 123250);
            return result.ambiguous ? "ambiguous" : result.copy?.name;
        }
        await resize(a, target.size);
        const first = await match();
        await resize(b, target.size);
        const both = await match();
        await resize(a, 0);
        return [first, both, await match()];
    });
    assert.deepEqual(matches, ["A.mkv", "ambiguous", "B.mkv"]);
    // Simulate a restored directory that needs the user's permission again.
    await page.addInitScript(() => {
        const query = FileSystemHandle.prototype.queryPermission;
        FileSystemHandle.prototype.queryPermission = function (mode) {
            return this.name === "Shows" ? Promise.resolve("prompt") : query.call(this, mode);
        };
    });
    await page.reload();
    await page.click("#manageSources");
    await page.locator("#folders li").nth(1).getByText("1 video").waitFor();
    const folders = page.locator("#folders li");
    assert.match(await folders.first().innerText(), /^Shows/);
    assert.match(await folders.last().innerText(), /^Archive/);
    await folders.first().getByRole("button", { name: "Allow access" }).click();
    await folders.first().getByText("1 video").waitFor();
    await folders.last().getByRole("button", { name: "Remove" }).click();
    await folders.nth(1).waitFor({ state: "detached" });
    await page.evaluate(async () => {
        const root = await navigator.storage.getDirectory();
        const shows = await root.getDirectoryHandle("Shows");
        await shows.getFileHandle("Two.webm", { create: true });
        const unavailable = await shows.getDirectoryHandle("Offline", { create: true });
        await unavailable.getFileHandle("Three.webm", { create: true });
        const values = FileSystemDirectoryHandle.prototype.values;
        FileSystemDirectoryHandle.prototype.values = function () {
            if (this.name === "Offline") {
                FileSystemDirectoryHandle.prototype.values = values;
                throw new DOMException("Unavailable", "NotReadableError");
            }
            return values.call(this);
        };
    });
    await page.getByRole("button", { name: "Rescan" }).click();
    await page.getByRole("button", { name: "Rescan" }).waitFor();
    assert.match(await folders.first().innerText(), /2 videos.*incomplete/i,
        "one offline subfolder must not hide the readable videos");
    await page.getByRole("button", { name: "Rescan" }).click();
    await page.locator("#folders").getByText("3 videos · Saved", { exact: true }).waitFor();
    await page.click("#closeSources");
    await page.fill("#name", "Folder viewer");
    await page.fill("#room", "Folder recovery");
    await page.click("#connect");
    await page.click("#openImport");
    await page.setInputFiles("#listFile", { name: "episodes.txt", mimeType: "text/plain",
        buffer: Buffer.from("Two.webm\n") });
    await page.click("#closeList");
    await page.locator("#notice").filter({ hasText: "could not play" }).waitFor();
    assert(await page.isVisible("#retryMatch"), "failed automatic copy must offer another lookup");
    // Repair the same file in place. A retry must fetch a fresh File.
    await page.evaluate(async data => {
        const root = await navigator.storage.getDirectory();
        const shows = await root.getDirectoryHandle("Shows");
        const file = await shows.getFileHandle("Two.webm");
        const writer = await file.createWritable();
        await writer.write(Uint8Array.from(atob(data), c => c.charCodeAt(0)));
        await writer.close();
    }, fs.readFileSync(video, "base64"));
    await page.click("#retryMatch");
    await page.waitForSelector("#toggle:enabled");
    assert.equal(await page.innerText("#title"), "Two.webm");
    await page.click("#leave");
    await page.click("#manageSources");
    await page.getByRole("button", { name: "Remove" }).click();
    await page.locator("#folders li").waitFor({ state: "detached" });
    await page.reload();
    await page.click("#manageSources");
    await page.waitForFunction(() => document.querySelector("#serverInfo").textContent.length);
    assert.equal(await page.locator("#folders li").count(), 0);
    await page.close();
    console.log("Saved folder priority, nested scans, rescan and removal passed.");
}

async function authFixture() {
    // Refuse STARTTLS on a local endpoint. The gateway must close the
    // connection before transmitting a Hello, even with a permissive INI.
    const received = [], frames = [];
    let closed = false;
    const server = net.createServer(socket => {
        socket.on("close", () => { closed = true; });
        createInterface({ input: socket }).on("line", line => {
            received.push(JSON.parse(line));
            socket.write('{"TLS":{"startTLS":"false"}}\n');
        });
    });
    server.listen(0, "127.0.0.1");
    await once(server, "listening");
    try {
        const tcp = server.address().port;
        const config = path.join(output, "test-auth.ini");
        const password = "test-only-login";
        fs.writeFileSync(config, "[server_data]\nhost=127.0.0.1\nport=" + tcp +
            "\npassword=" + password + "\ntlsPolicy=PreferTls\n");
        const web = start(bin("sorotte-web"), [], {
            SOROTTE_WEB_LISTEN: "127.0.0.1:0", SOROTTE_WEB_DESKTOP_SERVER: "1",
            SOROTTE_WEB_SERVER: "127.0.0.1:" + tcp, SOROTTE_CLIENT_CONFIG_PATH: config,
        });
        await until("protected gateway", () => web.output?.includes("Sorotte Web at"));
        const url = web.output.match(/http:\/\/127\.0\.0\.1:\d+/)[0];
        const page = await newPage();
        page.on("websocket", ws => {
            for (const event of ["framesent", "framereceived"]) ws.on(event, f => frames.push(f.payload));
        });
        await page.goto(url + "/#room=Protected");
        await page.waitForSelector("#roomServer:visible");
        assert.equal(await page.inputValue("#roomServer"), "127.0.0.1:" + tcp);
        await page.click("#connect");
        await page.locator("#joinError").filter({ hasText: /TLS/ }).waitFor();
        await until("connection closed before login", () => closed);
        assert.deepEqual(received, [{ TLS: { startTLS: "send" } }]);
        const token = require("node:crypto").createHash("md5").update(password).digest("hex");
        const exposed = frames.join("") + await page.innerText("body") + web.output;
        assert(!exposed.includes(password) && !exposed.includes(token));
        assert(await page.isHidden("#session"));
        await page.close();
        web.kill();
        console.log("Saved password withheld when the fixture declined TLS.");
    } finally { server.close(); }
}

async function desktopServerFixture(tcp) {
    const config = path.join(output, "desktop.ini");
    const endpoint = "localhost:" + tcp;
    // Use the real, passwordless fixture server for the desktop destination.
    // The isolated destination is deliberately unused, so a fallback cannot pass.
    fs.writeFileSync(config, "[server_data]\nhost=localhost\nport=" + tcp +
        "\ntlsPolicy=PreferTls\n[client_settings]\nname=NotTheBrowser\nroom=Unrelated\n");
    const web = start(bin("sorotte-web"), [], {
        SOROTTE_WEB_LISTEN: "127.0.0.1:0", SOROTTE_WEB_SERVER: "127.0.0.1:" + await port(),
        SOROTTE_WEB_DESKTOP_SERVER: "1", SOROTTE_CLIENT_CONFIG_PATH: config,
    });
    await until("desktop gateway", () => web.output?.includes("Sorotte Web at"));
    const url = web.output.match(/http:\/\/127\.0\.0\.1:\d+/)[0];
    assert.equal(await (await fetch(url + "/desktop-server")).text(), endpoint);
    const page = await newPage({ viewport: { width: 390, height: 840 } });
    page.setDefaultTimeout(8000);
    page.on("pageerror", error => errors.push(error.message));
    // Drop only the browser transport. The server stays up with the room
    // and the viewer's readiness membership intact.
    const tokens = [];
    page.on("websocket", ws => ws.on("framereceived", ({ payload }) => {
        const hello = JSON.parse(payload).Hello;
        if (hello) tokens.push(hello.sorotteReadinessReconnectToken);
    }));
    await page.addInitScript(() => {
        window.WebSocket = class extends WebSocket {
            constructor(...args) {
                super(...args);
                window.disconnectViewer = () => this.close();
            }
        };
    });
    try {
        await page.goto(url + "/#room=Screening");
        await page.waitForSelector("#roomServer:visible");
        assert.equal(await page.inputValue("#roomServer"), endpoint);
        assert(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
        await page.fill("#name", "WebGuest");
        await page.click("#connect");
        await page.waitForSelector("#session");
        await page.waitForSelector('#items button[aria-current="true"]');
        assert.deepEqual(await page.locator("#items button").allTextContents(), ["1. test.webm"]);
        await page.waitForFunction(() => document.querySelector("#people").textContent.includes("Desktop"));
        await page.setInputFiles("#file", video);
        await page.click("#ready");
        await page.waitForSelector('#ready[aria-pressed="true"]');
        await page.evaluate(() => window.disconnectViewer());
        await until("replacement desktop connection", () => tokens.length >= 2);
        assert(tokens[0] && tokens[1] === tokens[0], "readiness membership was not restored");
        await page.waitForSelector("#toggle:enabled");
        await page.waitForSelector('#ready[aria-pressed="true"]');
        await page.waitForSelector('#items button[aria-current="true"]');
        const invite = page.url();
        assert.equal(new URLSearchParams(new URL(invite).hash.slice(1)).get("server"), endpoint);
        await page.click("#leave");
        assert(await page.isVisible("#recentRooms"));
        await page.goto(url + "/#room=Screening&server=local");
        await page.reload();
        await page.waitForSelector("#roomServer:visible");
        assert.equal(await page.inputValue("#roomServer"), "local");
        assert(await page.isHidden("#recentRooms"));
        await page.selectOption("#roomServer", endpoint);
        assert(await page.isVisible("#recentRooms"));
        // A stale open tab must not silently send a room login to a new target.
        const failure = await page.evaluate(async () => {
            const socket = new WebSocket(new URL("/session?desktop=other.invalid", location.href));
            return new Promise((resolve, reject) => {
                socket.onmessage = event => resolve(JSON.parse(event.data).Error?.message);
                socket.onclose = () => reject(Error("Missing server change warning"));
            });
        });
        assert.match(failure, /server changed/);
        console.log("Saved desktop server, existing mpv participant, late playlist and stale destination checks passed.");
    } finally {
        await page.close();
        web.kill();
    }
}

async function run() {
    if (!live && !["plex-login", "auth", "youtube-web"].includes(scenario)) {
        execFileSync(process.env.FFMPEG || "ffmpeg", ["-loglevel", "error", "-f", "lavfi", "-i",
            "testsrc2=size=320x180:rate=20", "-t", "50", "-c:v", "libvpx", "-deadline", "realtime",
            "-g", "20", "-an", video], { windowsHide: true });
    }
    const tcp = await port();
    start(bin("sorotte-server"), ["--ipv4-only", "--interface-ipv4", "127.0.0.1", "--port", String(tcp)]);
    if (scenario === "live-stock") {
        mark(scenario);
        profile = fs.mkdtempSync(path.join(require("node:os").tmpdir(), "sorotte-stock-"));
        return require("./web-stock.cjs").check({ port, start, bin, tcp, until, output, profile,
            attachDesktop: () => startDesktop(tcp, true, "Screening") });
    }
    const web = start(bin("sorotte-web"), [], {
        SOROTTE_WEB_LISTEN: "127.0.0.1:0", SOROTTE_WEB_SERVER: "127.0.0.1:" + tcp,
    });
    await until("gateway", () => web.output?.includes("Sorotte Web at"));
    const url = web.output.match(/http:\/\/127\.0\.0\.1:\d+/)[0];
    // A tab on another origin must not be able to attach to the local server.
    const upgrade = require("node:http").get(url + "/session", { headers: {
        Origin: "https://other.invalid", Connection: "Upgrade", Upgrade: "websocket",
        "Sec-WebSocket-Version": "13", "Sec-WebSocket-Key": "dGhlIHNhbXBsZSBub25jZQ==",
    }, timeout: 4000 });
    const [response] = await Promise.race([once(upgrade, "response"), once(upgrade, "upgrade")]);
    response.resume();
    upgrade.destroy();
    assert.equal(response.statusCode, 403);
    const options = { executablePath: process.env.CHROMIUM || undefined, headless: true,
        args: ["--mute-audio", "--disable-gpu"] };
    if (runs("folders") || runs("plex-login") || scenario === "brave") {
        profile = fs.mkdtempSync(path.join(require("node:os").tmpdir(), "sorotte-profile-"));
        const restart = async () => {
            await persistent?.close();
            persistent = await chromium.launchPersistentContext(profile, { ...options, serviceWorkers: "block" });
            await guard(persistent);
            persistent.on("page", page => page.on("pageerror", error => errors.push(error.message)));
            return persistent;
        };
        await restart();
        if (runs("folders")) {
            mark("folders");
            await savedFolderFixture(url, persistent);
            await dropFixture(url, persistent, output);
        }
        if (runs("plex-login")) {
            mark("plex-login");
            await plexLoginFixture(url, persistent, output, restart);
        }
        if (scenario === "brave") {
            mark("Brave folder drop");
            await require("./web-sources.cjs").braveDrop(url, persistent, output);
        }
        await persistent.close();
        persistent = null;
        if (["folders", "plex-login"].includes(scenario)) return;
    }
    browser = await chromium.launch(options);
    console.log("Browser", browser.version());
    if (live) {
        mark(scenario);
        return require("./web-live.cjs").check({
            url, newPage, until, output,
            attach: scenario === "live-mpv" ? page => attachDesktop(page, tcp, true) : null,
        });
    }
    if (runs("audio") || runs("history") || runs("local-plex") || runs("cross-plex")) makeAudio();
    const cases = {
        mobile: () => mobileFixture(url),
        completion: () => completionFixture(url),
        ordering: () => require("./web-room-order.cjs").check({
            url, newPage, video, installEditDelay, until, start, bin, port, errors,
        }),
        auth: authFixture,
        controls: async () => {
            await viewingFixture(url);
            await sharedSettingsFixture(url);
            async function join(name, room, width) {
                const page = await newPage({ viewport: { width, height: 850 } });
                const sockets = [];
                page.on("websocket", ws => sockets.push(ws));
                page.sockets = sockets;
                page.setDefaultTimeout(6500);
                await page.goto(url + "/#" + new URLSearchParams({ room }));
                await page.fill("#name", name);
                await page.click("#connect");
                await page.waitForSelector("#session");
                return page;
            }
            await checkScrubRelease(await join("Scrubber", "Scrub", 1200));
            const base = "Film 20:00" + "\u{1f39e}".repeat(11);
            const fullName = "\u{1f39e}".repeat(16);
            const fullMessage = "\u{1f39e}".repeat(150);
            const long = await join(fullName, base + "b", 1200);
            await long.fill("#message", fullMessage);
            assert.deepEqual([
                [...await long.inputValue("#name")].length,
                [...await long.inputValue("#message")].length,
            ], [16, 150], "name and chat limits count Unicode characters");
            await long.locator("#people").getByText(fullName).waitFor();
            await long.press("#message", "Enter");
            await long.getByText(fullMessage).waitFor();
            const tooLong = "x".repeat(151);
            await long.fill("#message", tooLong);
            await long.press("#message", "Enter");
            await long.locator("#notice").getByText(/150 characters/).waitFor();
            assert.equal(await long.inputValue("#message"), tooLong);
            for (const alias of ["/chat", "/ch"]) {
                const draft = alias + " " + tooLong;
                await long.fill("#message", draft);
                await long.press("#message", "Enter");
                assert.equal(await long.inputValue("#message"), draft, "preserve an overlong chat command");
                await long.locator("#notice").getByText(/150 characters/).waitFor();
            }
            await long.click("#roomsButton");
            await long.fill("#controllerPassword", "AB-123-456");
            await long.click("#controlSubmit");
            await long.locator("#controlResult").getByText(/21 characters/).waitFor();
            assert.equal(await long.innerText("#roomTitle"), base + "b");
            await long.close();
            const host = await join("Host", base, 1200);
            for (const [draft, reason] of [["/delete 0", /playlist/i], ["/queue", /YouTube/], ["/select 5", /playlist/i]]) {
                await host.fill("#message", draft);
                await host.press("#message", "Enter");
                assert.equal(await host.inputValue("#message"), draft, "keep invalid playlist commands editable");
                assert.match(await host.innerText("#notice"), reason);
            }
            await host.fill("#message", "/offset 0.125");
            await host.press("#message", "Enter");
            await host.locator("#notice").getByText(/Personal offset 0.125/).waitFor();
            await host.click("#settingsButton");
            assert.equal(await host.inputValue("#offset"), "0.125");
            assert(await host.locator("#preferences").evaluate(form => form.checkValidity()),
                "a chat offset must leave unrelated settings editable");
            assert.equal(await host.isChecked("#history"), false);
            await host.fill("#seekStep", "23");
            await host.fill("#forwardAt", "6");
            await host.click("#preferences .primary");
            assert.equal(await host.innerText("#ahead"), "+23s");
            await host.click("#settingsButton");
            assert.equal(await host.inputValue("#offset"), "0.125");
            await host.click("#closeSettings");
            await host.click("#roomsButton");
            await host.fill("#controllerPassword", "AB-123-456");
            await host.click("#controlSubmit");
            await host.waitForFunction(base => document.querySelector("#roomTitle").textContent.startsWith("+" + base + ":"), base);
            await host.locator("#people").getByText(/Host .*Controller/).waitFor();
            const name = await host.innerText("#roomTitle");
            assert(!host.url().includes("AB-123-456"));
            // A controller has no password form. A room error must still
            // be visible, including when submitted outside the dialog.
            const destination = "x".repeat(36);
            await host.fill("#message", "/room " + destination);
            await host.press("#message", "Enter");
            const draft = await host.inputValue("#message");
            const notice = await host.innerText("#notice");
            await host.click("#roomsButton");
            assert(await host.isHidden("#controllerForm"));
            await host.fill("#switchName", destination);
            await host.click("#switchForm button");
            const reason = /35 characters/;
            assert.deepEqual({
                dialog: reason.test(await host.innerText("#roomsDialog")),
                chat: reason.test(notice),
                editable: draft === "/room " + destination,
            }, { dialog: true, chat: true, editable: true });
            await host.click("#closeRooms");
            assert.equal(await host.innerText("#roomTitle"), name);
            // Opening another invite in the same tab may only change the
            // fragment. The connected room still owns the invite button.
            const joinedUrl = host.url();
            await host.evaluate(() => {
                navigator.clipboard.writeText = async text => { window.copiedInvite = text; };
                location.hash = "room=Elsewhere&server=old&password=AB-123-456";
            });
            assert.equal(await host.innerText("#roomTitle"), name);
            await host.click("#invite");
            assert.equal(await host.evaluate(() => window.copiedInvite), joinedUrl);
            assert.equal(host.url(), joinedUrl);
            const guest = await join("Friend", name, 480);
            await guest.click("button[data-panel=members]");
            await guest.locator("#people").getByText(/Host .*Controller/).waitFor();
            assert(await guest.isDisabled("#empty .youtube"));
            await guest.click("#roomsButton");
            await guest.fill("#controllerPassword", "AB-123-457");
            await guest.click("#controlSubmit");
            await guest.locator("#controlResult").getByText(/Incorrect/).waitFor();
            await guest.fill("#controllerPassword", "AB-123-456");
            await guest.click("#controlSubmit");
            await guest.waitForSelector("#empty .youtube:enabled");
            await guest.click("#roomsButton");
            await guest.fill("#switchName", "Second");
            await guest.click("#switchForm button");
            await guest.locator("#roomTitle").getByText("Second").waitFor();
            await guest.click("#roomsButton");
            await guest.locator("#roomList button").filter({ hasText: name }).waitFor();
            await guest.fill("#switchName", name);
            await guest.click("#switchForm button");
            await guest.locator("#roomTitle").getByText(name).waitFor();
            // The desktop session remembers controller rights in memory until disconnect.
            await guest.waitForSelector("#empty .youtube:enabled");
            assert.equal(guest.sockets.length, 1);
            assert.equal(host.sockets.length, 1);
            await guest.close();
            await checkBufferingReports(host);
            const viewer = await join("Viewer", name, 480);
            await checkGuestRecovery(host, viewer);
            await viewer.close();
            await host.close();
        },
        "youtube-web": () => require("./web-youtube.cjs").browserFixture(url, newPage, until),
        ac3: async () => {
            makeAudio("ac3");
            await audioFixture(url, "AC-3");
        },
        audio: async () => { await audioFixture(url); await trackFixture(url); await retryAudioFixture(url); },
        history: () => localPlexFixture(url, tcp, false, false, true),
        "local-plex": () => localPlexFixture(url, tcp),
        "cross-plex": () => localPlexFixture(url, tcp, false, true),
        legacy: () => localPlexFixture(url, tcp, true),
        playlist: () => playlistFixture(url),
        plex: () => plexFixture(url, tcp),
        room: () => roomFixture(url, web, tcp),
        youtube: async () => {
            // Retain only clock evidence from this synthetic room. Avoid
            // recording whole frames, provider URLs or media metadata.
            const history = [];
            const start = performance.now();
            const record = (source, state) => {
                const { position, paused, doSeek, setBy, sorotteTransportRevision, browser, attempt, eof } = state;
                history.push({ ms: Math.round(performance.now() - start), source,
                    roomRevision: sorotteTransportRevision ?? room?.sorotteTransportRevision,
                    position, paused, doSeek, setBy, browser, attempt, eof });
                if (history.length > 80) history.shift();
            };
            const page = await viewer(url, "Alice", 1350, "Videos", record);
            try {
                const { desktop, command } = await attachDesktop(page, tcp, false, "Videos");
                await youtubeFixture(page, desktop, command, until, record);
                // No gesture in this scenario seeks beyond 31 seconds.
                assert(!history.some(e => e.source === "room" && e.doSeek && e.position >= 49.5),
                    "The failed 50-second track produced a room seek");
            } catch (error) {
                console.error("YouTube player and room clocks", JSON.stringify(history));
                throw error;
            } finally {
                await page.close();
            }
        },
    };
    if (scenario === "brave") {
        mark("Brave AVC and E-AC-3");
        makeAudio("eac3", true);
        await audioFixture(url);
        mark("Brave late join and playlist");
        return cases.playlist();
    }
    assert(scenario === "all" || Object.hasOwn(cases, scenario), "Unknown scenario " + scenario);
    for (const [name, test] of Object.entries(cases)) {
        if (!runs(name)) continue;
        mark(name);
        await test();
        assert.deepEqual(errors, []);
    }
}

async function startDesktop(tcp, external, roomName) {
    const pipe = process.platform === "win32" ? "\\\\.\\pipe\\sorotte-web-" + process.pid + roomName : path.join(output, roomName + ".sock");
    const command = await mpv(pipe, external);
    const desktop = start(bin("sorotte-cli"), ["--no-gui", "--no-store", "--config-root", output, "-a", "127.0.0.1:" + tcp,
        "-n", "Desktop", "-r", roomName], { SOROTTE_CLIENT_MPV_IPC_PATH: pipe, SOROTTE_CLIENT_STDIN: "1",
            SOROTTE_CLIENT_MAX_CONNECTED_RUNTIME_SECONDS: external ? "150" : "90", SOROTTE_CLIENT_READY_AT_START: "1" });
    return { command, desktop };
}

async function attachDesktop(alice, tcp, external = false, roomName = "Screening") {
    const { command, desktop } = await startDesktop(tcp, external, roomName);
    await until("desktop participant", async () => (await alice.innerText("#people")).includes("Desktop"));
    // mpv must find the shared basename in its own directory. There is no
    // startup file argument to bypass the playlist.
    if (!external) await until("desktop playlist file", async () =>
        (await alice.locator("#people li").filter({ hasText: "Desktop" }).innerText()).includes("test.webm"));
    return { command, desktop };
}

async function roomFixture(url, web, tcp) {
    const alice = await viewer(url, "Alice", 1350);
    const bob = await viewer(alice.url(), "Bob", 390);
    await until("two ready guests", () => alice.locator("#people .yes").count().then(n => n === 2));
    await bob.click("button[data-panel=messages]");
    await bob.fill("#message", "Hello <b>room</b>");
    await bob.press("#message", "Enter");
    await alice.getByText("Hello <b>room</b>").waitFor();
    await alice.evaluate(() => document.activeElement.blur());
    await alice.keyboard.down("Space");
    const time = page => page.evaluate(() => document.querySelector("video").currentTime);
    const paused = page => page.evaluate(() => document.querySelector("video").paused);
    await until("browser play", async () => (await time(bob)) > 0.3);
    // A key repeat can arrive after the first toggle has reached both tabs.
    await alice.keyboard.down("Space");
    await alice.keyboard.up("Space");
    await bob.click("#ahead");
    await until("browser seek", async () => (await time(alice)) > 10);
    assert.equal(room.paused, false, "holding Space should play once without pausing again");
    await alice.keyboard.press("Space");
    await until("browser pause", async () => await paused(alice) && await paused(bob));
    assert(Math.abs(await time(alice) - await time(bob)) < 0.5);
    console.log("Guest invite, roster, readiness, chat, browser play, seek and pause passed.");
    const { command, desktop } = await attachDesktop(alice, tcp);
    await desktopServerFixture(tcp);
    const mpvTime = () => command("get_property", "time-pos");
    const mpvPaused = () => command("get_property", "pause");
    // Wait for sustained agreement with fresh server samples. A single play
    // event can predate a delayed seek, especially when controlling mpv.
    async function playingTogether(label, pages) {
        let since, sample;
        try {
            await until(label, async () => {
                const positions = await Promise.all([mpvTime(), ...pages.map(time)]);
                const pauses = await Promise.all([mpvPaused(), ...pages.map(paused)]);
                const now = performance.now();
                const age = now - room?.received;
                const expected = room?.position + age / 1000;
                sample = { positions, pauses, room };
                if (!room || room.paused || age > 2500 || pauses.some(Boolean) ||
                    positions.some(p => Math.abs(p - expected) > 0.45)) {
                    since = undefined;
                    return false;
                }
                since ??= now;
                return now - since >= 1500;
            });
        } catch (error) {
            console.error(label, sample);
            throw error;
        }
    }
    await sleep(1200);
    const remote = await newPage({ viewport: { width: 390, height: 760 } });
    remote.setDefaultTimeout(8000);
    await remote.goto(alice.url());
    await remote.fill("#name", "Remote");
    await remote.check("#remoteOnly");
    await remote.click("#connect");
    await remote.waitForSelector("#ahead:enabled");
    await remote.reload();
    await remote.waitForSelector("#ahead:enabled");
    assert.equal(await remote.locator("video").evaluate(video => video.currentSrc), "");
    assert(await remote.isHidden("#ready"));
    const target = await time(alice) + 10;
    await remote.click("#ahead");
    await until("browser to mpv seek", async () => Math.abs(await mpvTime() - target) < 0.6);
    await remote.click("#toggle");
    await until("browser to mpv play", async () => !(await mpvPaused()));
    await playingTogether("browser to mpv playback settled", [alice, bob]);
    const drift = Math.abs(await time(alice) - await mpvTime());
    await remote.close();
    console.log("Remote-only tab controlled both browsers and desktop mpv.");
    console.log("Observed local browser/mpv offset", drift.toFixed(3), "seconds");
    assert(drift < 1);
    await command("set_property", "pause", true);
    await until("mpv to browser pause", async () => await paused(alice) && await paused(bob));
    await until("paused positions", async () => {
        const sample = await Promise.all([mpvTime(), time(alice), time(bob)]);
        return room?.paused && sample.every(p => Math.abs(p - room.position) < 0.25);
    });
    // A player-only offset must never reach a peer, even briefly before
    // a later room sample restores the correct position.
    const anchor = room.position;
    // Signed CLI arguments are relative to the previous offset.
    for (const [argument, offset] of [[6, 6], [-10, -4], [0, 0]]) {
        const before = room.received;
        desktop.stdin.write("offset " + argument + "\n");
        await until("private desktop offset " + offset, async () => {
            const peers = await Promise.all([time(alice), time(bob)]);
            assert(room.paused && [room.position, ...peers].every(t => Math.abs(t - anchor) < 0.5),
                "a personal offset moved the paused room");
            return room.received > before && Math.abs(await mpvTime() - anchor - offset) < 0.35;
        });
    }
    desktop.stdin.write("play\n");
    await playingTogether("CLI Play after offset changes", [alice, bob]);
    desktop.stdin.write("pause\n");
    await until("CLI pause", async () =>
        room.paused && await mpvPaused() && await paused(alice) && await paused(bob));
    await command("seek", 7, "absolute+exact");
    // A seek can reach the browser before mpv finishes applying the room's
    // acknowledgement. Start playback only after all three have settled.
    let settled;
    await until("mpv to browser seek", async () => {
        const positions = await Promise.all([mpvTime(), time(alice), time(bob)]);
        if (!room?.paused || Math.abs(room.position - 7) > 0.25 ||
            positions.some(position => Math.abs(position - 7) > 0.25)) {
            settled = undefined;
            return false;
        }
        settled ??= performance.now();
        return performance.now() - settled >= 1100;
    });
    await command("set_property", "pause", false);
    await playingTogether("mpv to browser play", [alice, bob]);
    await alice.screenshot({ path: path.join(output, "mixed.png") });
    await bob.click("#leave");
    await until("leave", async () => !(await alice.innerText("#people")).includes("Bob"));
    console.log("Mixed mpv room and departure passed.");
    const closed = once(web, "exit");
    web.kill();
    await closed;
    await alice.waitForSelector("#connection.offline");
    assert(await paused(alice));
    start(bin("sorotte-web"), [], {
        SOROTTE_WEB_LISTEN: new URL(url).host, SOROTTE_WEB_SERVER: "127.0.0.1:" + tcp,
    });
    await alice.waitForSelector("#toggle:enabled");
    await until("reconnected guest", async () => (await alice.innerText("#people")).includes("Desktop"));
    await playingTogether("reconnected video", [alice]);
    assert.deepEqual(await alice.locator("#items button").allTextContents(), ["1. test.webm"]);
    console.log("Gateway restart and rejoin passed.");

    // Require a real mpv participant in the technical cohort. An ordinary
    // Play or timeout must not satisfy the coordinated-start assertion.
    await alice.click("#toggle");
    await until("room paused", async () => await paused(alice) && await mpvPaused());
    // Keep the same physical mpv attempt at EOF. A paused rewind and
    // one-click replay each need fresh player evidence. The second pass
    // must also reach a confirmed room finish.
    const atEnd = () => until("confirmed room and mpv end", async () =>
        room?.sorottePlaylistEnded && room.paused && await mpvPaused() &&
        await command("get_property", "eof-reached") && await time(alice) > 49);
    const seek = async seconds => {
        await alice.fill("#message", "/seek " + seconds);
        await alice.press("#message", "Enter");
        await until("both players seek to " + seconds, async () =>
            Math.abs(await time(alice) - seconds) < 0.7 && Math.abs(await mpvTime() - seconds) < 0.7);
    };
    await seek(47);
    await alice.click("#toggle");
    await atEnd();
    await seek(47);
    assert(await mpvPaused());
    await alice.click("#toggle");
    await atEnd();
    // A redundant Pause can change the readiness owner. A forward skip
    // cannot rewind the room, or turn a confirmed finish into a plain pause.
    const endedAt = room.received;
    desktop.stdin.write("pause\nseek +10\n");
    await until("still at a confirmed end", async () => {
        assert(room.sorottePlaylistEnded && room.paused && room.position >= 49.9);
        return room.received > endedAt;
    });
    desktop.stdin.write("offset -3\n");
    await until("personal offset applied at the finish", async () => Math.abs(await mpvTime() - 47) < 0.4);
    desktop.stdin.write("play\n");
    await until("negative offset holds the first frame", async () =>
        !room.paused && await time(alice) > 0.6 && await time(alice) < 2.8 &&
        await mpvPaused() && await mpvTime() < 0.2);
    await until("negative offset released on room time", async () =>
        !await mpvPaused() && await mpvTime() > 0.6 && Math.abs(await time(alice) - await mpvTime() - 3) < 0.5);
    desktop.stdin.write("offset 0\n");
    await playingTogether("CLI replay after a second mpv finish", [alice]);
    assert(await mpvTime() < 10);
    await alice.click("#toggle");
    await until("pause for another finish", async () => room.paused && await mpvPaused());
    await seek(47);
    await alice.click("#toggle");
    await atEnd();
    await alice.click("#toggle");
    await playingTogether("browser replay after CLI replay", [alice]);
    assert(await mpvTime() < 10);
    await alice.click("#toggle");
    await until("replayed room paused", async () => await paused(alice) && await mpvPaused());
    console.log("Mixed mpv rewind, second finish and replay passed.");

    const next = path.join(output, "Next.webm");
    fs.copyFileSync(video, next);
    await alice.click("#settingsButton");
    await alice.selectOption("#start", "allEligible");
    await alice.click("#preferences .primary");
    await alice.setInputFiles("#moreFiles", next);
    await alice.locator("#items button").nth(1).click();
    await alice.getByText("Waiting for viewers", {exact:true}).waitFor();
    assert(await alice.isDisabled("#position"));
    assert.match(await alice.innerText("#toggle"), /I’m ready|Waiting…/);
    await until("desktop switched file", async () => (await command("get_property", "filename")) === "Next.webm");
    desktop.stdin.write("ready\n");
    if (await alice.getAttribute("#ready", "aria-pressed") !== "true") await alice.click("#ready");
    await playingTogether("mixed coordinated start", [alice]);
    await alice.locator("#people li").filter({hasText:"Desktop"}).locator(".phase").filter({hasText: "Playing"}).waitFor();
    console.log("Mixed browser and mpv coordinated start passed.");
    const last = path.join(output, "Last.webm");
    fs.copyFileSync(video, last);
    await alice.setInputFiles("#moreFiles", last);
    await alice.locator("#items button").nth(2).waitFor();
    await alice.waitForFunction(() => document.querySelector("#position:enabled")?.max > 49);
    await alice.locator("#position").evaluate(element => {
        element.value = "46";
        element.dispatchEvent(new Event("change"));
    });
    await until("both players near the end", async () => await time(alice) > 45 && await mpvTime() > 45);
    desktop.stdin.write("offset 2\n");
    await until("mpv finishes ahead of the room", async () =>
        await command("get_property", "eof-reached") && await time(alice) < 49.8);
    desktop.stdin.write("offset 4\n");
    await until("browser and mpv advance together", async () =>
        await alice.innerText("#title") === "Last.webm" && await command("get_property", "filename") === "Last.webm");
    console.log("Mixed browser and mpv completion passed.");
    await bob.close();

    // A player already parked on the last frame can be the only one left
    // to confirm the finish. Observe the server independently of mpv.
    const controller = await newPage({ viewport: { width: 1350, height: 850 } });
    let clock;
    controller.on("websocket", ws => ws.on("framereceived", ({ payload }) => {
        const state = JSON.parse(payload).State?.playstate;
        if (state) clock = state;
    }));
    await controller.goto(alice.url());
    await controller.fill("#name", "Controller");
    await controller.check("#remoteOnly");
    await controller.click("#connect");
    await controller.waitForSelector("#toggle:enabled");
    await alice.close();
    await until("only mpv and the remote", async () => await controller.locator("#people li").count() === 2);
    desktop.stdin.write("pause\noffset 0\n");
    await until("last item paused", async () => clock?.paused && await mpvPaused());
    await controller.fill("#message", "/seek 46");
    await controller.press("#message", "Enter");
    await until("room at 46", async () => clock.position === 46 && Math.abs(await mpvTime() - 46) < 0.3);
    desktop.stdin.write("offset 8\n");
    await until("last frame before Play", async () => await mpvTime() > 49.8 && await mpvPaused());
    desktop.stdin.write("seek 21\n");
    await until("desktop rewind", async () => clock.position === 21 && Math.abs(await mpvTime() - 29) < 0.3);
    desktop.stdin.write("undo\n");
    await until("Undo restored room time", async () => clock.position === 46 && await mpvTime() > 49.8);
    await controller.click("#toggle");
    await until("mpv waiting before room end", async () => !clock.paused &&
        clock.position < 49 && await command("get_property", "eof-reached"));
    desktop.stdin.write("p\n");
    await until("toggle pauses the room", () => clock.paused && clock.position >= 46 && clock.position < 50);
    await controller.click("#toggle");
    await until("room resumed", () => !clock.paused);
    desktop.stdin.write("offset 11\n");
    await until("sole player confirmed the finish", () =>
        clock.paused && clock.sorottePlaylistEnded && Math.abs(clock.position - 50) < 0.1);
    // With no offset, seeking while paused can also leave mpv parked
    // without a playing sample. Only the subsequent Play may finish.
    desktop.stdin.write("offset 0\nseek 40\n");
    await until("rewound from confirmed end", async () => clock.paused && clock.position === 40 &&
        Math.abs(await mpvTime() - 40) < 0.3);
    await controller.fill("#message", "/seek 50");
    await controller.press("#message", "Enter");
    // mpv can display the final frame before it sets eof-reached on Play.
    await until("paused on the unconfirmed last frame", async () =>
        clock.paused && clock.position === 50 && !clock.sorottePlaylistEnded &&
        await mpvPaused() && Math.abs(await mpvTime() - 50) < 0.1);
    const pausedRevision = clock.sorotteTransportRevision;
    await controller.click("#toggle");
    await until("Play confirmed the final pause at zero offset", async () => clock.paused &&
        clock.sorottePlaylistEnded && clock.position === 50 && clock.sorotteTransportRevision > pausedRevision &&
        await mpvPaused() && await command("get_property", "eof-reached"));

    // Keep the same mpv load across a new room membership. A positive
    // offset parks the decoder before the shared endpoint. Old completion
    // events cannot finish the row and Play must still finish it once.
    desktop.stdin.write("seek 46\n");
    await until("rewound before changing rooms", async () =>
        clock.paused && clock.position === 46 && Math.abs(await mpvTime() - 46) < 0.3);
    desktop.stdin.write("offset 8\n");
    await until("mpv parked before rejoining", async () => await mpvTime() > 49.8 && await mpvPaused());
    const member = controller.locator("#people li").filter({hasText: "Desktop"});
    desktop.stdin.write("room Away\n");
    await until("desktop left the room", async () => await member.count() === 0);
    desktop.stdin.write("room Screening\n");
    await member.filter({hasText: "Last.webm"}).waitFor();
    assert(clock.paused && clock.position === 46 && !clock.sorottePlaylistEnded);
    await controller.click("#toggle");
    await until("rejoined player waits for the room", async () =>
        !clock.paused && clock.position < 49 && await command("get_property", "eof-reached"));
    await until("rejoined player confirms the final pause", () =>
        clock.paused && clock.sorottePlaylistEnded && clock.position === 50);
    console.log("Sole mpv player held at its last frame passed Undo, toggle, rejoining and completion.");

    // Use a fresh room. Replacing a previous coordinated-start barrier
    // legitimately changes the transport revision even with no user seek.
    const watching = await newPage({ viewport: { width: 1350, height: 850 } });
    await watching.goto(new URL("/#room=Returning", controller.url()).href);
    await watching.fill("#name", "Watching");
    await watching.click("#connect");
    await watching.waitForSelector("#session");
    await waitForFilePicker(watching);
    await watching.setInputFiles("#file", [video, next]);
    await watching.waitForSelector("#toggle:enabled");
    await controller.fill("#message", "/room Returning");
    await controller.press("#message", "Enter");
    await controller.locator("#roomTitle").getByText("Returning").waitFor();
    await controller.locator("#items button").nth(1).waitFor();
    desktop.stdin.write("offset 0\nroom Returning\n");
    await member.filter({hasText: "test.webm"}).waitFor();
    await controller.fill("#message", "/seek 10");
    await controller.press("#message", "Enter");
    await until("old desktop clock", async () => clock.paused && clock.position === 10 &&
        Math.abs(await mpvTime() - 10) < 0.3 && Math.abs(await time(watching) - 10) < 0.3);
    const leaveRoom = async () => {
        desktop.stdin.write("room Away\n");
        await until("desktop left", async () => await member.count() === 0);
    };
    const returnToRoom = async () => {
        desktop.stdin.write("room Returning\n");
        await member.filter({hasText: "Next.webm"}).waitFor();
    };
    await leaveRoom();
    await controller.locator("#items button").nth(1).click();
    await until("remote changed row while desktop was away", () => clock.paused && clock.position === 0);
    await until("watcher loaded the new row", async () => await watching.innerText("#title") === "Next.webm");
    await watching.waitForSelector("#toggle:enabled");
    await controller.waitForSelector("#toggle:enabled");
    await controller.fill("#message", "/seek 32");
    await controller.press("#message", "Enter");
    await until("new room clock", async () => clock.paused && clock.position === 32 &&
        !clock.doSeek && Math.abs(await time(watching) - 32) < 0.3);
    const revision = clock.sorotteTransportRevision;
    assert(Number.isInteger(revision));
    const verifyReturn = async () => {
        // Wait through two fresh server samples. A single mpv probe can
        // catch the right frame just before the outgoing stale heartbeat.
        for (let i = 0; i < 2; i++) {
            const previous = clock;
            await until("fresh paused clock after returning", () => clock !== previous);
            assert(clock.paused && clock.position === 32);
            assert.equal(clock.sorotteTransportRevision, revision);
        }
        assert.equal(await command("get_property", "filename"), "Next.webm");
        assert(await mpvPaused() && Math.abs(await mpvTime() - 32) < 0.3);
    };
    await returnToRoom();
    await verifyReturn();
    assert(await paused(watching) && Math.abs(await time(watching) - 32) < 0.3);
    await watching.close();
    await until("sole desktop before switching", async () => await controller.locator("#people li").count() === 2);
    for (let trip = 0; trip < 2; trip++) {
        if (trip) await sleep(210);
        await leaveRoom();
        await sleep(430);
        await returnToRoom();
    }
    await verifyReturn();
    await controller.close();
    console.log("Changing rows while away and two quick room switches preserved playback and revision.");
    desktop.kill();
    ipc.destroy();
    assert.deepEqual(errors, []);
    console.log("Screenshots saved to", output);
}

run().then(() => assert.deepEqual(errors, [])).catch(async error => {
    process.exitCode = 1;
    console.error("Failed at", stage, error, errors, room);
    // A real extractor may log signed stream URLs. Never export them.
    if (!live) for (const child of children) console.error(child.spawnfile, child.output?.slice(-900));
    const contexts = persistent ? [persistent] : browser?.contexts() || [];
    let index = 0;
    await Promise.all(contexts.flatMap(context => context.pages()).map(async page => {
        const file = path.join(output, "failure-" + ++index + ".png");
        await page.screenshot({ path: file, timeout: 3000 }).catch(() => {});
    }));
}).finally(async () => {
    ipc?.destroy();
    const exited = children.reverse().filter(child => child.pid && child.exitCode === null && !child.signalCode)
        .map(child => {
            const closed = once(child, "close");
            child.kill();
            return closed;
        });
    await Promise.all([...exited, persistent?.close(), browser?.close()]);
    // On Windows Chromium cache handles can outlive the context close.
    // Wait for the OS to release them and still fail if cleanup cannot finish.
    if (profile) await fs.promises.rm(profile, { recursive: true, maxRetries: 10 });
});
