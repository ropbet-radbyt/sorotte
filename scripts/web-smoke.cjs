// Real Sorotte server, two independent browser contexts, and the CLI attached to mpv.
// All media and client settings are synthetic. Requires local debug builds.
const { chromium } = require("playwright");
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

const root = path.resolve(__dirname, "..");
const bin = name => path.join(root, "target", "debug", name + (process.platform === "win32" ? ".exe" : ""));
const output = fs.mkdtempSync(path.join(root, "target", "web-smoke-"));
const video = path.join(output, "test.webm");
const mkv = path.join(output, "stereo.mkv");
const children = [];
let browser, ipc;
const errors = [];
let room;

function start(command, args, overrides = {}) {
    const env = Object.fromEntries(Object.entries(process.env).filter(([key]) => !key.startsWith("SOROTTE_")));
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

async function mpv(endpoint) {
    // Serve the generated test clip in place of the fixture's external URLs.
    const hook = path.join(output, "youtube-fixture.lua");
    fs.writeFileSync(hook, `mp.add_hook("on_load", 5, function()
        local url = mp.get_property("path", "")
        if string.find(url, "Fixture", 1, true) then
            -- Network playback uses cache observations during seek preparation.
            mp.set_property("file-local-options/cache", "yes")
            mp.set_property("stream-open-filename", "test.webm")
        end
    end)`);
    start(process.env.MPV || "mpv", ["--no-config", "--idle=yes", "--vo=null", "--ao=null", "--pause",
        "--keep-open=yes", "--no-ytdl", "--script=" + hook, "--input-ipc-server=" + endpoint]);
    await until("mpv IPC", async () => {
        ipc = net.createConnection(endpoint);
        try { await once(ipc, "connect"); return true; } catch { return false; }
    });
    const lines = createInterface({ input: ipc });
    lines.on("error", () => {});
    let sequence = 0;
    return (...command) => new Promise((resolve, reject) => {
        const id = ++sequence;
        const timer = setTimeout(() => reject(Error("No mpv reply")), 3000);
        function handle(line) {
            const result = JSON.parse(line);
            if (result.request_id !== id) return;
            lines.off("line", handle);
            clearTimeout(timer);
            if (result.error === "success") resolve(result.data);
            else reject(Error(result.error));
        }
        lines.on("line", handle);
        ipc.write(JSON.stringify({ command, request_id: id }) + "\n");
    });
}

async function viewer(url, name, width) {
    const page = await browser.newPage({ viewport: { width, height: 850 } });
    page.setDefaultTimeout(6000);
    page.on("pageerror", error => errors.push(error.message));
    page.on("console", message => { if (message.type() === "error") errors.push(message.text().slice(0, 160)); });
    if (name === "Alice") page.on("websocket", ws => {
        room = null;
        ws.on("framereceived", ({ payload }) => {
            const state = JSON.parse(payload).State?.playstate;
            if (state) room = { ...state, received: performance.now() };
        });
    });
    await page.goto(url);
    if (name === "Alice") {
        await page.screenshot({ path: path.join(output, "join.png") });
        await page.fill("#room", "Screening");
    }
    assert.equal(await page.inputValue("#room"), "Screening");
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
    await page.screenshot({ path: path.join(output, name + ".png"), fullPage: true });
    assert(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
    await page.setInputFiles("#file", video);
    await page.waitForSelector("#toggle:enabled");
    await page.click("#ready");
    await page.waitForSelector('#ready[aria-pressed="true"]');
    return page;
}

async function playlistFixture(url) {
    const files = ["One.webm", "Two.webm", "Three.webm", "Private.webm"].map(name =>
        ({ name, mimeType: "video/webm", buffer: fs.readFileSync(video) }));
    const first = await browser.newPage(), second = await browser.newPage();
    const edits = [];
    const row = (page, index) => page.locator("#items button").nth(index);
    const current = (page, name) => page.waitForFunction(name =>
        document.querySelector('#items button[aria-current="true"]')?.textContent.endsWith(name) &&
        document.querySelector("#title").textContent === name && !document.querySelector("#toggle").disabled, name);
    for (const page of [first, second]) {
        page.setDefaultTimeout(6000);
        page.on("pageerror", e => errors.push(e.message));
        page.on("websocket", ws => ws.on("framesent", ({ payload }) => {
            if (payload.includes("Private.webm")) errors.push("Unmatched local file disclosed");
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
    await first.setInputFiles("#file", files[2]);
    await current(first, "Three.webm");
    assert.equal(edits.length, 2);
    await first.close();
    await second.close();
    console.log("Late join at a nonzero row and position, local matching, append, shared selection and missing copy passed.");
}

async function localPlexFixture(url, tcp, legacy = false) {
    const roomName = legacy ? "Legacy" : "Local";
    const link = url + "/#room=" + roomName;
    const name = legacy ? "Episode 02 [1080p].webm" : "Episode 02 [1080p].mkv";
    const mimeType = legacy ? "video/webm" : "video/x-matroska";
    const bytes = fs.readFileSync(legacy ? video : mkv);
    const host = legacy ? new net.Socket() : await browser.newPage();
    const guest = await browser.newPage();
    if (!legacy) await watchAudio(guest);
    const sent = [], lookups = [];
    guest.setDefaultTimeout(8000);
    guest.on("pageerror", e => errors.push(e.message));
    guest.on("websocket", ws => ws.on("framesent", ({ payload }) => sent.push(payload)));
    const server = "https://library.plex.direct:32400";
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
                clientIdentifier: "library", accessToken: "server-secret", connections: [{ uri: server }] }]);
        }
        if (u.origin === server && req.headers()["x-plex-token"] === "server-secret") {
            if (u.pathname === "/library/sections") return respond({ MediaContainer: { Directory: [
                { key: "1", type: "movie" }, { key: "2", type: "show" }, { key: "3", type: "artist" }] } });
            if (/^\/library\/sections\/[12]\/all$/.test(u.pathname)) {
                const file = u.searchParams.get("file"), size = u.searchParams.get("mediaSize");
                lookups.push({ file, size, type: u.searchParams.get("type") });
                let rows = [];
                if (u.pathname.includes("/2/") && u.searchParams.get("type") === "4") {
                    if (file === name && scenario === "direct") rows = [item(22, name)];
                    if (file === name && scenario === "ambiguous") rows = [item(22, name), item(23, name)];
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
        if (legacy) {
            await once(host.connect(tcp, "127.0.0.1"), "connect");
            host.write(JSON.stringify({ Hello: { username: "First", room: { name: roomName }, version: "1.7.5" } }) + "\n");
            host.write(JSON.stringify({ Set: { file: { name, size: bytes.length, duration: 50 } } }) + "\n");
        } else {
            await host.goto(link);
            await host.click("#connect");
            await host.waitForSelector("#session");
            await host.setInputFiles("#file", { name, mimeType, buffer: bytes });
            await host.waitForSelector("#toggle:enabled");
            await host.waitForFunction(name => document.querySelector("#people").textContent.includes(name), name);
            await host.click("#ahead");
            await until("host seek", () => host.evaluate(() => document.querySelector("video").currentTime > 9));
        }
        await guest.goto(link);
        await guest.fill("#name", "Second");
        await guest.click("#connect");
        await guest.waitForFunction(name => document.querySelector("#people").textContent.includes(name), name);
        await guest.getByRole("button", { name: "Find on Plex" }).click();
        await guest.click("#linkPlex");
        await guest.waitForSelector("#toggle:enabled");
        assert(lookups.some(q => q.file === name && q.type === "4"));
        if (legacy) {
            assert(lookups.some(q => q.size === String(bytes.length)));
            assert.equal(await guest.innerText("#title"), "S01E02 [987].webm");
        } else {
            assert.equal(await guest.innerText("#title"), name);
            await until("Plex joined at room time", () => guest.evaluate(() => document.querySelector("video").currentTime > 9));
            assert.equal(await host.locator("#items button").count(), 1);
            await guest.click("#toggle");
            await guest.waitForFunction(() => window.level?.() > 0.05);
            await guest.click("#toggle");
            await guest.waitForFunction(() => document.querySelector("video").paused && window.level() === 0);
            console.log("Plex E-AC-3 audio played over a credentialed media URL at the room position.");
        }
        assert(!/playlistChange|playlistIndex|account-secret|server-secret|plex\.direct|\/private\//.test(sent.join("")));
        console.log("Local file to Plex passed", scenario);
        if (!legacy) {
            scenario = "ambiguous";
            await guest.click("#sourceBar .plex");
            await guest.click("#unlink");
            await guest.click("#closePlex");
            await guest.getByRole("button", { name: "Find on Plex" }).click();
            await guest.click("#linkPlex");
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

        const page = await browser.newPage();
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
                            { title: "The sequel", ratingKey: "456", type: "movie" }] }] } });
                    if (u.pathname === "/library/metadata/321") return respond({ MediaContainer: { Metadata: [
                        { Media: [{ Part: [{ file: "/private/Example.webm", key: "/library/parts/2/stream.webm", size }] }] }] } });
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
        send({ Set: { playlistChange: { files: [] }, playlistIndex: { index: null } } });
        await page.waitForSelector("#playlist", { state: "hidden" });
        await page.click("#sourceBar .plex");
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
        await page.fill("#query", "sequel");
        await page.press("#query", "Enter");
        await page.getByText("The sequel").click();
        await until("append Plex to mixed playlist", () => shared.files.length === 3);
        assert.equal(shared.sorottePlexPlaylistUris[0], reference);
        assert.match(shared.sorottePlexPlaylistUris[2], /^plex:\/\/unitserver\/metadata\/456\?/);
        assert.equal(await page.innerText("#title"), "Example.webm");
        const late = await browser.newPage();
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
                window.level = () => {
                    meter.getFloatTimeDomainData(samples);
                    return Math.max(...samples);
                };
            }
            return connect.call(this, dest, ...args);
        };
    });
}

async function audioFixture(url) {
    execFileSync(process.env.FFMPEG || "ffmpeg", ["-loglevel", "error", "-i", video, "-f", "lavfi",
        "-i", "sine=frequency=440:sample_rate=48000", "-t", "20", "-c:v", "copy", "-c:a", "eac3",
        "-ac", "2", mkv], { windowsHide: true });
    const page = await browser.newPage();
    page.setDefaultTimeout(7000);
    page.on("pageerror", error => errors.push(error.message));
    await watchAudio(page);
    await page.goto(url + "/#room=Sound");
    await page.click("#connect");
    await page.waitForSelector("#session");
    await page.setInputFiles("#file", mkv);
    await page.click("#toggle:enabled");
    await page.waitForFunction(() => window.level?.() > 0.05);
    assert.equal(await page.innerText("#audioStatus"), "E-AC-3 audio");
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
    console.log("E-AC-3 signal, mute, seek, pause and return to native sound passed.");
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
    });
    await page.getByRole("button", { name: "Rescan" }).click();
    await page.locator("#folders").getByText("2 videos").waitFor();
    await page.getByRole("button", { name: "Remove" }).click();
    await page.locator("#folders li").waitFor({ state: "detached" });
    await page.reload();
    await page.click("#manageSources");
    await page.waitForFunction(() => document.querySelector("#serverInfo").textContent.length);
    assert.equal(await page.locator("#folders li").count(), 0);
    await page.close();
    console.log("Saved folder priority, nested scans, rescan and removal passed.");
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
    const page = await browser.newPage({ viewport: { width: 390, height: 840 } });
    page.setDefaultTimeout(8000);
    page.on("pageerror", error => errors.push(error.message));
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
        const invite = page.url();
        assert.equal(new URLSearchParams(new URL(invite).hash.slice(1)).get("server"), endpoint);
        await page.click("#leave");
        await page.goto(url + "/#room=Screening&server=local");
        await page.reload();
        await page.waitForSelector("#roomServer:visible");
        assert.equal(await page.inputValue("#roomServer"), "local");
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
    execFileSync(process.env.FFMPEG || "ffmpeg", ["-loglevel", "error", "-f", "lavfi", "-i",
        "testsrc2=size=320x180:rate=20", "-t", "50", "-c:v", "libvpx", "-deadline", "realtime",
        "-g", "20", "-an", video], { windowsHide: true });
    const tcp = await port();
    start(bin("sorotte-server"), ["--ipv4-only", "--interface-ipv4", "127.0.0.1", "--port", String(tcp)]);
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
    // Exercise handle storage in a normal profile. An empty path creates a
    // temporary profile that Playwright removes when this context closes.
    const context = await chromium.launchPersistentContext("", options);
    context.setDefaultTimeout(8000);
    context.on("page", page => page.on("pageerror", error => errors.push(error.message)));
    try {
        await savedFolderFixture(url, context);
        await dropFixture(url, context, output);
        await plexLoginFixture(url, context, output);
    }
    finally { await context.close(); }
    browser = await chromium.launch(options);
    await audioFixture(url);
    await localPlexFixture(url, tcp);
    await localPlexFixture(url, tcp, true);
    await playlistFixture(url);
    await plexFixture(url, tcp);
    const alice = await viewer(url, "Alice", 1350);
    const bob = await viewer(alice.url(), "Bob", 390);
    await until("two ready guests", () => alice.locator("#people .yes").count().then(n => n === 2));
    await bob.fill("#message", "Hello <b>room</b>");
    await bob.press("#message", "Enter");
    await alice.getByText("Hello <b>room</b>").waitFor();
    await alice.click("#toggle");
    const time = page => page.evaluate(() => document.querySelector("video").currentTime);
    const paused = page => page.evaluate(() => document.querySelector("video").paused);
    await until("browser play", async () => (await time(bob)) > 0.3);
    await bob.click("#ahead");
    await until("browser seek", async () => (await time(alice)) > 10);
    await alice.click("#toggle");
    await until("browser pause", async () => await paused(alice) && await paused(bob));
    assert(Math.abs(await time(alice) - await time(bob)) < 0.5);
    console.log("Guest invite, roster, readiness, chat, browser play, seek and pause passed.");
    const pipe = process.platform === "win32" ? "\\\\.\\pipe\\sorotte-web-" + process.pid : path.join(output, "mpv.sock");
    const command = await mpv(pipe);
    const desktop = start(bin("sorotte-cli"), ["--no-gui", "--no-store", "--config-root", output, "-a", "127.0.0.1:" + tcp,
        "-n", "Desktop", "-r", "Screening"], { SOROTTE_CLIENT_MPV_IPC_PATH: pipe, SOROTTE_CLIENT_STDIN: "1",
            SOROTTE_CLIENT_MAX_CONNECTED_RUNTIME_SECONDS: "90", SOROTTE_CLIENT_READY_AT_START: "1" });
    await until("desktop participant", async () => (await alice.innerText("#people")).includes("Desktop"));
    // mpv must find the shared basename in its own directory. There is no
    // startup file argument to bypass the playlist.
    await until("desktop playlist file", async () =>
        (await alice.locator("#people li").filter({ hasText: "Desktop" }).innerText()).includes("test.webm"));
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
    const target = await time(alice) + 10;
    await alice.click("#ahead");
    await until("browser to mpv seek", async () => Math.abs(await mpvTime() - target) < 0.6);
    await alice.click("#toggle");
    await until("browser to mpv play", async () => !(await mpvPaused()));
    await playingTogether("browser to mpv playback settled", [alice, bob]);
    const drift = Math.abs(await time(alice) - await mpvTime());
    console.log("Observed local browser/mpv offset", drift.toFixed(3), "seconds");
    assert(drift < 1);
    await command("set_property", "pause", true);
    await until("mpv to browser pause", async () => await paused(alice) && await paused(bob));
    await until("paused positions", async () => {
        const sample = await Promise.all([mpvTime(), time(alice), time(bob)]);
        return room?.paused && sample.every(p => Math.abs(p - room.position) < 0.25);
    });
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
    await youtubeFixture(alice, desktop, command, until);
    assert.deepEqual(errors, []);
    console.log("Screenshots saved to", output);
}

run().catch(async error => {
    process.exitCode = 1;
    console.error(error, errors, room);
    for (const child of children) console.error(child.spawnfile, child.output?.slice(-900));
    for (const context of browser?.contexts() || []) {
        for (const page of context.pages()) {
            console.error((await page.locator("body").innerText()).slice(0,700),
                await page.evaluate(() => document.querySelector("video")?.currentTime));
        }
    }
}).finally(async () => {
    ipc?.destroy();
    for (const child of children.reverse()) if (child.exitCode === null) child.kill();
    await browser?.close();
});
