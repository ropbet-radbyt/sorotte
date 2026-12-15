// Real Sorotte server, two independent browser contexts, and the CLI attached to mpv.
// All media and client settings are synthetic. Requires local debug builds.
const { chromium } = require("playwright");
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
    start(process.env.MPV || "mpv", ["--no-config", "--idle=yes", "--vo=null", "--ao=null", "--pause",
        "--keep-open=yes", "--input-ipc-server=" + endpoint]);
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
    await page.screenshot({ path: path.join(output, name + ".png"), fullPage: true });
    assert(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
    await page.setInputFiles("#file", video);
    await page.waitForSelector("#toggle:enabled");
    await page.click("#ready");
    await page.waitForSelector('#ready[aria-pressed="true"]');
    return page;
}

async function plexFixture(url, tcp) {
    // Seed the initial playlist over the real desktop protocol. Plex itself is
    // intercepted entirely inside an isolated test browser context.
    const host = net.createConnection(tcp, "127.0.0.1");
    try {
        await once(host, "connect");
        const lines = createInterface({ input: host });
        const send = message => host.write(JSON.stringify(message) + "\n");
        let selected = false;
        lines.on("line", line => {
            const message = JSON.parse(line);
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
        page.on("websocket", ws => ws.on("framesent", ({ payload }) => sent.push(payload)));
        page.on("pageerror", e => errors.push(e.message));
        await page.route("https://**/*", async route => {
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
                if (u.pathname === "/library/parts/2/stream.webm" && u.searchParams.get("X-Plex-Token") === "server-secret") {
                    const bytes = fs.readFileSync(video);
                    return route.fulfill({ headers: { ...headers, "Accept-Ranges": "bytes",
                        "Content-Range": "bytes 0-" + (bytes.length - 1) + "/" + bytes.length },
                        status: 206, contentType: "video/webm", body: bytes });
                }
                if (req.headers()["x-plex-token"] === "server-secret") {
                    if (u.pathname === "/hubs/search") return respond({ MediaContainer: { Hub: [
                        { Metadata: [{ title: "A movie", ratingKey: "321", type: "movie" }] }] } });
                    if (u.pathname === "/library/metadata/321") return respond({ MediaContainer: { Metadata: [
                        { Media: [{ Part: [{ file: "/private/Example.webm", key: "/library/parts/2/stream.webm", size: 1024 }] }] }] } });
                }
            }
            errors.push("Unexpected request for " + u.pathname);
            return route.abort();
        });
        await page.goto(url + "/#room=Library");
        await page.fill("#name", "Viewer");
        await page.click("#connect");
        await page.waitForSelector('#items button[aria-current="true"]');
        await page.click("#items button");
        await page.click("#linkPlex");
        await page.getByText("Open room selection").click();
        await page.waitForSelector("#toggle:enabled");
        await page.waitForFunction(() => document.querySelector("#people").textContent.includes("Example.webm"));
        send({ Set: { playlistChange: { files: [] } } });
        await page.click("#sharePlex");
        await page.waitForSelector('#items button[aria-current="true"]');
        assert(sent.some(frame => frame.includes("plex://unitserver/metadata/321?")));
        await page.click("#sourceBar .plex");
        await page.fill("#query", "movie");
        await page.press("#query", "Enter");
        await page.getByText("A movie").waitFor();
        await page.click("#unlink");
        await page.waitForSelector("#video", { state: "hidden" });
        await page.close();
        assert(requests.includes("/library/parts/2/stream.webm"));
        assert(!/account-secret|server-secret|plex\.direct|\/private\//.test(sent.join("")));
        console.log("Plex fixture passed: pre-join playlist, PIN, discovery, Direct Play, search and private credentials.");
    } finally {
        host.destroy();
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
    browser = await chromium.launch({ executablePath: process.env.CHROMIUM || undefined, headless: true,
        args: ["--mute-audio", "--disable-gpu"] });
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
    start(bin("sorotte-cli"), ["--no-gui", "--no-store", "--config-root", output, "-a", "127.0.0.1:" + tcp,
        "-n", "Desktop", "-r", "Screening", video], { SOROTTE_CLIENT_MPV_IPC_PATH: pipe,
            SOROTTE_CLIENT_MAX_CONNECTED_RUNTIME_SECONDS: "90", SOROTTE_CLIENT_READY_AT_START: "1" });
    await until("desktop participant", async () => (await alice.innerText("#people")).includes("Desktop"));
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
    await sleep(1200);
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
    await until("mpv to browser seek", async () => Math.abs(await time(bob) - 7) < 0.8);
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
    console.log("Gateway restart and rejoin passed.");
    await plexFixture(url, tcp);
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
