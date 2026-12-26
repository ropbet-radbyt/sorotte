// Explicit opt-in only. Never print raw exceptions, URLs, media names or page contents.
const fs = require("node:fs");
const path = require("node:path");
const { randomBytes } = require("node:crypto");
const { setTimeout: sleep } = require("node:timers/promises");
const { chromium } = require("../crates/sorotte-web/node_modules/playwright");
const { dropFolder } = require("./web-sources.cjs");
const { origin, checkGateway, checkHosted, profile, options, settings } = require("./web-qa-profile.cjs");

let stage = "configuration";
function mark(label) {
    stage = label;
    console.log("Checking", label);
}

function requireTrue(value) {
    if (!value) throw Error(stage);
}

async function until(check, timeout = 20000) {
    const end = Date.now() + timeout;
    do {
        if (await check()) return;
        await sleep(180);
    } while (Date.now() < end);
    throw Error(stage);
}

function episode(folder) {
    const names = fs.readdirSync(folder, { withFileTypes: true })
        .filter(entry => entry.isFile() && /\.(mkv|mp4|webm)$/i.test(entry.name))
        .map(entry => entry.name).sort();
    requireTrue(names.length);
    const name = names[0];
    const file = path.join(folder, name);
    const size = fs.statSync(file).size;
    requireTrue(size > 0);
    return { folder, name, file, size };
}

async function join(context, target, name, scan = false, plex = false) {
    const page = await context.newPage();
    page.setDefaultTimeout(25000);
    if (plex) {
        await guardMedia(page, target);
        // Keep QA preferences in this page. Never change an account's history.
        await page.addInitScript(quality => {
            const get = Storage.prototype.getItem;
            Storage.prototype.getItem = function(key) {
                if (key === "sorotte.playback") return JSON.stringify({ quality, history: false });
                return get.call(this, key);
            };
        }, target.fallback ? "auto" : target.convert ? "720" : "direct");
    }
    const invite = new URLSearchParams({ room: target.room });
    if (target.server !== "hosted") invite.set("server", target.server);
    await page.goto(target.site + "/#" + invite);
    requireTrue(new URL(page.url()).origin === target.site);
    await page.waitForSelector("#connect:enabled");
    requireTrue(await page.inputValue("#roomServer") === target.server);
    requireTrue(await page.inputValue("#room") === target.room);
    if (plex) {
        mark("restore saved Plex login and selected server");
        await page.waitForFunction(() => document.querySelector("#servers").value !== "");
    }
    if (scan) {
        mark("tab-only folder scan");
        await page.click("#manageSources");
        await dropFolder(page, target.folder);
        await page.locator("#folders small").filter({ hasText: /^[1-9]\d* videos? · This tab$/ }).waitFor();
        await page.click("#closeSources");
    }
    mark("join " + name);
    await page.fill("#name", name);
    await page.click("#connect");
    await page.waitForSelector("#session", { timeout: 48000 });
    requireTrue(await page.innerText("#roomTitle") === target.room);
    const joined = new URL(page.url());
    requireTrue(joined.origin === target.site && joined.hash === "#" + invite);
    return page;
}

async function loaded(page, target, source) {
    await page.waitForSelector('#items button[aria-current="true"]');
    await page.waitForSelector("#toggle:enabled");
    requireTrue(await page.locator("#items button").count() === 1);
    requireTrue(await page.getAttribute("#title", "title") === (source === "Plex" ? target.match?.name : target.name));
    requireTrue(Boolean((await page.innerText("#title")).trim()));
    requireTrue((await page.innerText("#usingSource")).startsWith(source));
    if (source === "Plex" && target.convert) requireTrue((await page.innerText("#usingSource")).includes("Converting"));
    await ready(page);
}

async function ready(page) {
    if (await page.getAttribute("#ready", "aria-pressed") !== "true") await page.click("#ready:enabled");
    await page.waitForSelector('#ready[aria-pressed="true"]');
}

async function sample(page) {
    return page.locator("video").evaluate(v => ({
        time: v.currentTime, paused: v.paused, frames: v.getVideoPlaybackQuality().totalVideoFrames,
        audio: v.webkitAudioDecodedByteCount || 0, error: !!v.error,
    }));
}

async function sync(host, guest, longSeek = false) {
    mark("two ready participants");
    // A departure can clear the remaining viewer's readiness. Enter the
    // next round only after both clients see the new two-person roster.
    for (const page of [host, guest]) {
        await until(async () => await page.locator("#people li").count() === 2);
        await ready(page);
    }
    await until(async () => await host.locator("#people .yes").count() === 2);
    mark("play and decode");
    const before = await Promise.all([sample(host), sample(guest)]);
    await host.click("#toggle");
    const both = () => Promise.all([sample(host), sample(guest)]);
    await until(async () => (await both()).every((v, i) =>
        !v.paused && !v.error && v.time > before[i].time + 1 && v.frames > before[i].frames));
    mark("guest seek and sustained clock agreement");
    const from = (await sample(guest)).time;
    await guest.click("#ahead");
    let since;
    await until(async () => {
        const [a, b] = await both();
        if (a.paused || b.paused || a.time < from + 9 || Math.abs(a.time - b.time) > 0.5) {
            since = null;
            return false;
        }
        since ??= a.time;
        return a.time > since + 1.5;
    });
    if (longSeek) {
        mark("long seek outside the initial Plex buffer");
        const goal = await guest.locator("#position").evaluate(el => {
            const goal = Math.floor(Number(el.max) * 0.5);
            el.value = String(goal);
            el.dispatchEvent(new Event("change"));
            return goal;
        });
        requireTrue(goal > from + 60);
        const started = Date.now();
        let aligned;
        await until(async () => {
            const [a, b] = await both();
            if (a.paused || b.paused || a.error || b.error ||
                a.time < goal || b.time < goal || Math.abs(a.time - b.time) > 0.5) {
                aligned = null;
                return false;
            }
            aligned ??= a.time;
            return a.time > aligned + 1.5;
        }, 35000);
        console.log("Long seek including 1.5s sustained sync (ms)", Date.now() - started);
    }
    mark("pause and decoded audio");
    await host.click("#toggle");
    await until(async () => {
        const [a, b] = await both();
        return a.paused && b.paused && Math.abs(a.time - b.time) < 0.5;
    });
    const paused = await both();
    console.log("Paused offset (ms)", Math.round(Math.abs(paused[0].time - paused[1].time) * 1000));
    requireTrue(paused.every((v, i) => v.audio > before[i].audio));
    return paused[0].time;
}

async function fromFile(local, account, target) {
    const host = await join(local, target, "QAHost");
    mark("start an empty playlist from the approved file");
    requireTrue(await host.locator("#items button").count() === 0);
    await host.setInputFiles("#file", target.file);
    await loaded(host, target, "Local file");
    const lateJoin = async () => {
        const guest = await join(account || local, target, "QAGuest", !account, !!account);
        mark(account ? "automatic local to Plex match" : "automatic local folder match");
        await loaded(guest, target, account ? "Plex" : "Local ·");
        return guest;
    };
    const guest = await lateJoin();
    if (account) console.log("Verified Plex content against local ranges. Same basename", target.match.name === target.name);
    const time = await sync(host, guest);
    mark("leave and rejoin");
    await guest.click("#leave");
    await guest.close();
    await until(async () => await host.locator("#people li").count() === 1);
    const returning = await lateJoin();
    mark("restore paused position after rejoin");
    await until(async () => {
        const v = await sample(returning);
        return v.paused && Math.abs(v.time - time) < 0.5;
    });
    console.log(account ? "Passed local to Plex and rejoin" : "Passed local to folder and rejoin");
    await returning.close();
    await host.close();
}

// Plex may expose a virtual or renamed file. Check two bounded ranges
// against the approved local episode before permitting actual playback.
async function sameContent(url, target, request = fetch) {
    const length = 65536;
    if (target.size < 2 * length) return false;
    const file = fs.openSync(target.file, "r");
    try {
        for (const start of [0, target.size - length]) {
            const end = start + length - 1;
            const response = await request(url, { headers: { Range: "bytes=" + start + "-" + end },
                redirect: "error", signal: AbortSignal.timeout(8000) });
            if (response.status !== 206 || Number(response.headers.get("content-length")) !== length ||
                response.headers.get("content-range") !== "bytes " + start + "-" + end + "/" + target.size) {
                await response.body?.cancel();
                return false;
            }
            const local = Buffer.alloc(length);
            if (fs.readSync(file, local, 0, length, start) !== length ||
                !local.equals(Buffer.from(await response.arrayBuffer()))) return false;
        }
        return true;
    } finally { fs.closeSync(file); }
}

function candidateParts(data, target) {
    const parts = [];
    for (const item of data.Metadata || []) {
        if (item.type !== "episode" || !/^\d+$/.test(item.ratingKey)) continue;
        for (const [mediaIndex, media] of (item.Media || []).entries()) {
            if (media.Part?.length !== 1) continue;
            const part = media.Part[0];
            if (part.file && Number(part.size) === target.size &&
                /^\/library\/parts\/\d+\/(?:\d+\/)?[^?#\\/]+$/.test(part.key)) {
                parts.push({ mediaIndex, key: part.key, name: path.win32.basename(part.file), episode: String(item.ratingKey), season: String(item.parentRatingKey),
                    show: String(item.grandparentRatingKey), title: item.grandparentTitle });
            }
        }
    }
    return parts;
}

// Plex treats reading a part as new direct playback and can stop the
// previous transcode. Reuse the verified part for this run only, keyed by
// the exact account URL, library item, media version and file size.
async function verifiedPart(url, part, target, request = fetch) {
    const key = JSON.stringify([url.href, part.episode, part.mediaIndex, target.size]);
    if (!target.verified.has(key)) target.verified.set(key, sameContent(url, target, request).catch(() => false));
    return target.verified.get(key);
}

async function guardMedia(page, target) {
    const allowed = new Map();
    const pending = new Set();
    let conversion;
    page.on("response", response => {
        const url = new URL(response.url());
        if (url.hostname.endsWith(".plex.direct") && url.pathname.startsWith("/video/:/transcode/") &&
            (url.pathname.endsWith("start.m3u8") || !response.ok())) {
            const kind = url.pathname.endsWith("start.m3u8") ? "start" : url.pathname.endsWith("/stop") ? "stop" :
                url.pathname.endsWith("/decision") ? "decision" :
                url.pathname.endsWith(".m3u8") ? "playlist" : "segment";
            console.log("Transcode", kind, "HTTP", response.status());
            if (kind !== "stop" && !response.ok()) target.playbackErrors.push(response.status());
        }
        if (!url.hostname.endsWith(".plex.direct") || response.request().method() !== "GET" ||
            !/^\/library\/(sections\/\d+\/all|metadata\/\d+)$/.test(url.pathname) || !response.ok()) return;
        const inspect = response.json().then(({ MediaContainer }) => {
            for (const part of candidateParts(MediaContainer, target)) {
                allowed.set(url.origin + part.key, part);
            }
        }).catch(() => console.log("Metadata response unavailable")).finally(() => pending.delete(inspect));
        pending.add(inspect);
    });
    await page.route("https://**/*", async route => {
        const req = route.request();
        const url = new URL(req.url());
        let ok = url.origin === target.site ||
            (url.hostname === "plex.tv" && url.pathname === "/api/v2/resources");
        if (url.hostname.endsWith(".plex.direct")) {
            ok = /^\/(library\/(sections(\/\d+\/all)?|metadata\/\d+(\/children)?)|hubs\/search)$/.test(url.pathname);
            if (target.convert && url.pathname.startsWith("/video/:/transcode/universal/")) {
                const params = url.searchParams;
                const session = params.get("session");
                if (["start.m3u8", "decision"].includes(url.pathname.split("/").pop()) && /^[0-9a-f-]{36}$/.test(session)) {
                    await Promise.all([...pending]);
                    for (const [address, part] of allowed) {
                        if (new URL(address).origin !== url.origin ||
                            params.get("path") !== "/library/metadata/" + part.episode ||
                            params.get("mediaIndex") !== String(part.mediaIndex)) continue;
                        const source = new URL(address);
                        source.searchParams.set("X-Plex-Token", params.get("X-Plex-Token"));
                        if (!await verifiedPart(source, part, target)) continue;
                        target.match ??= part;
                        conversion = { origin: url.origin, session };
                        ok = true;
                        break;
                    }
                } else if (conversion?.origin === url.origin) {
                    ok = session === conversion.session || url.pathname.includes("/session/" + conversion.session + "/");
                }
            }
            if (url.pathname.startsWith("/library/parts/")) {
                await Promise.all([...pending]);
                const part = allowed.get(url.origin + url.pathname);
                if (part) {
                    ok = await verifiedPart(url, part, target);
                    if (ok) target.match ??= part;
                }
                if (!ok) console.error("Blocked media outside the approved match. Approved parts", allowed.size);
                // Force a decode error for the original without changing any
                // Plex data. The fallback HLS stream must still play for real.
                if (ok && target.fallback) {
                    if (req.resourceType() !== "media") return route.abort();
                    target.simulated.add(page);
                    return route.fulfill({ contentType: "video/webm", body: "unsupported fixture" });
                }
            }
        }
        if (ok && ["GET", "HEAD", "OPTIONS"].includes(req.method())) return route.continue();
        return route.abort();
    });
}

async function browse(page, target) {
    mark("Plex search and episode selection");
    const { show, season, episode, title } = target.match;
    requireTrue(title);
    await page.click("#empty .plex");
    await page.fill("#query", title);
    let action = () => page.press("#query", "Enter");
    for (let level = 0; level < 3; level++) {
        const [response] = await Promise.all([
            page.waitForResponse(r => r.request().method() === "GET" && r.ok() &&
                /^\/(hubs\/search|library\/metadata\/\d+\/children)$/.test(new URL(r.url()).pathname)),
            action(),
        ]);
        const { MediaContainer: data } = await response.json();
        const rows = (data.Metadata || (data.Hub || []).flatMap(h => h.Metadata || []))
            .filter(row => /^\d{1,20}$/.test(row.ratingKey) &&
                ["show", "season", "episode", "movie"].includes(row.type)).slice(0, 100);
        // Navigate by the exact episode and ancestor IDs learned on the
        // approved lookup. Never click the first fuzzy title result.
        const row = [episode, season, show].map(key => rows.find(item => String(item.ratingKey) === key)).find(Boolean);
        requireTrue(row);
        const button = page.locator("#results button").nth(rows.indexOf(row));
        if (String(row.ratingKey) === episode) {
            await button.click();
            const version = page.locator("#results button").filter({ hasText: target.match.name });
            await version.or(page.locator("#toggle:enabled")).first().waitFor();
            if (await version.count()) await version.click();
            return;
        }
        action = () => button.click();
    }
    throw Error(stage);
}

async function fromPlex(local, account, target) {
    const host = await join(account, target, "QAPlex", false, true);
    await browse(host, target);
    mark("Plex-originated playlist");
    await loaded(host, target, "Plex");
    const peer = await join(account, target, "QASecond", false, true);
    mark("automatic Plex to Plex match");
    await loaded(peer, target, "Plex");
    if (process.env.WEB_QA_TEXT_TRACK === "1") {
        mark("embedded text over Plex");
        await peer.waitForFunction(() => document.querySelector("#subtitleTrack").options.length > 1);
        await peer.selectOption("#subtitleTrack", "1");
        await peer.waitForFunction(() => Array.from(document.querySelector("video").textTracks)
            .some(t => t.cues?.length && (t.mode === "showing" ||
                (t.mode === "hidden" && document.querySelector(".libassjs-canvas-parent canvas")))));
        await peer.selectOption("#subtitleTrack", "");
        console.log("Passed private Plex text track");
    }
    await sync(host, peer, process.env.WEB_QA_LONG_SEEK === "1");
    console.log("Passed Plex to Plex");
    await peer.close();
    await until(async () => await host.locator("#people li").count() === 1);
    const guest = await join(local, target, "QALocal", true);
    mark("automatic Plex to folder match");
    await guest.waitForSelector('#items button[aria-current="true"]');
    try {
        await loaded(guest, target, "Local ·");
    } catch (error) {
        if (await guest.isVisible("#retryMatch")) {
            console.error("Playlist arrived but the folder scan found no local match. Same basename",
                target.match.name === target.name);
        }
        throw error;
    }
    await sync(host, guest);
    console.log("Passed Plex to folder");
    await guest.close();
    await host.close();
}

module.exports = { candidateParts, sameContent, verifiedPart, episode, room };

// The desktop client uses an empty config root and only the approved
// working directory. It never inherits the user's desktop Plex settings.
async function desktop(local, target) {
    const { spawn } = require("node:child_process");
    const { once } = require("node:events");
    const { connectMpv } = require("./web-mpv-ipc.cjs");
    const page = await join(local, target, "QAWeb");
    mark("browser playlist for desktop");
    await page.setInputFiles("#file", target.file);
    await loaded(page, target, "Local file");
    const pipe = "\\\\.\\pipe\\" + target.room;
    const children = [];
    let connection;
    const start = (exe, args, extra = {}) => {
        const child = spawn(exe, args, {
            cwd: target.folder, windowsHide: true, stdio: ["pipe", "ignore", "ignore"],
            env: { ...process.env, ...extra },
        });
        children.push(child);
        return once(child, "spawn");
    };
    try {
        mark("isolated mpv and IPC");
        await start(process.env.MPV, ["--no-config", "--no-ytdl", "--load-scripts=no", "--idle=yes",
            "--vo=null", "--ao=null", "--pause", "--keep-open=always", "--input-ipc-server=" + pipe]);
        connection = await connectMpv(pipe, (_, check) => until(check, 6000));
        const { command } = connection;
        const get = name => command("get_property", name);
        mark("desktop joins local preview and resolves shared file");
        const build = process.env.WEB_TEST_BUILD || path.resolve(__dirname, "../target/debug");
        await start(path.join(build, "sorotte-cli.exe"), [
            "--no-gui", "--no-store", "--config-root", process.env.WEB_TEST_OUTPUT,
            "-a", "127.0.0.1:8999", "-n", "QADesktop", "-r", target.room,
        ], { SOROTTE_CLIENT_MPV_IPC_PATH: pipe, SOROTTE_CLIENT_STDIN: "1",
            SOROTTE_CLIENT_READY_AT_START: "1", SOROTTE_CLIENT_MAX_CONNECTED_RUNTIME_SECONDS: "90" });
        await until(async () => await page.locator("#people .yes").count() === 2);
        await until(async () => await get("filename").catch(() => "") === target.name);
        let trace = 0;
        const agree = async (paused) => {
            const v = await sample(page);
            const time = await get("time-pos");
            const stopped = await get("pause");
            if (performance.now() > trace) {
                console.log("Browser and mpv clocks (s)", v.time.toFixed(2), time.toFixed(2), "paused", v.paused, stopped);
                trace = performance.now() + 1000;
            }
            return v.paused === paused && stopped === paused && Math.abs(time - v.time) < 0.5;
        };
        async function playAndPause() {
            mark("browser to mpv playback");
            await page.click("#toggle");
            let playing;
            await until(async () => {
                if (!await agree(false)) {
                    playing = null;
                    return false;
                }
                playing ??= performance.now();
                return performance.now() - playing > 3500;
            });
            mark("mpv to browser pause");
            await command("set_property", "pause", true);
            // mpv can emit a second event as the previous room command settles.
            // Wait for acknowledgement on both clients before issuing the next one.
            let since;
            await until(async () => {
                if (!await agree(true)) {
                    since = null;
                    return false;
                }
                since ??= performance.now();
                return performance.now() - since > 1200;
            });
        }
        await playAndPause();
        mark("browser to mpv seek");
        const expected = (await sample(page)).time + 10;
        await page.click("#ahead");
        await until(async () => await agree(true) && Math.abs(await get("time-pos") - expected) < 0.5);
        await playAndPause();
        mark("mpv to browser seek");
        // Exercise both orders of mpv's position and seeking notifications.
        // Keep sampling after agreement so a delayed correction fails the test.
        for (const position of [30, 12, 36, 8, 42, 14, 52, 25, 15, 38, 29, 9, 35, 11]) {
            await command("seek", position, "absolute+exact");
            const atTarget = async () => await agree(true) && Math.abs((await sample(page)).time - position) < 0.5 &&
                Math.abs(await get("time-pos") - position) < 0.5;
            await until(atTarget);
            await sleep(500);
            requireTrue(await atTarget());
        }
    } finally {
        connection?.ipc.destroy();
        await Promise.all(children.reverse().filter(c => c.pid && c.exitCode === null && !c.signalCode).map(child => {
            const closed = once(child, "close");
            child.kill();
            return closed;
        }));
    }
}

function room() {
    return "Sorotte-QA-" + randomBytes(10).toString("hex");
}

async function run(mode) {
    requireTrue(["live-server", "live-plex", "live-integration", "live-desktop", "live-hosted"].includes(mode));
    const saved = JSON.parse(fs.readFileSync(settings));
    const hosted = mode === "live-hosted";
    const site = hosted ? saved.hosted : origin;
    mark(hosted ? "pinned hosted site" : "pinned preview and server");
    if (hosted) await checkHosted(site);
    else await checkGateway(saved.server);
    mark("approved episode folder");
    const previewRoom = mode === "live-plex" || mode === "live-desktop";
    const server = hosted ? "hosted" : previewRoom ? "local" : saved.server;
    const target = { ...episode(hosted ? saved.hostedFolder : saved.folder), room: room(), server, site,
        verified: new Map(), playbackErrors: [], simulated: new Set(),
        fallback: hosted && process.env.WEB_QA_TRANSCODE === "fallback",
        convert: hosted && ["1", "fallback"].includes(process.env.WEB_QA_TRANSCODE) };
    mark("isolated Brave viewers");
    const browser = await chromium.launch(options());
    let account;
    try {
        const local = await browser.newContext({ serviceWorkers: "block" });
        if (mode === "live-desktop") {
            await desktop(local, target);
        } else if (mode === "live-server") {
            await fromFile(local, null, target);
        } else {
            account = await profile();
            await account.grantPermissions(["local-network-access"], { origin: site });
            await fromFile(local, account, target);
            await fromPlex(local, account, { ...target, room: room() });
            if (target.convert) {
                mark("no failed Plex conversion requests");
                requireTrue(target.playbackErrors.length === 0);
                if (target.fallback) requireTrue(target.simulated.size === 4);
            }
        }
    } finally {
        try { await account?.close(); } finally { await browser.close(); }
    }
    console.log("Passed", mode);
}

if (require.main === module) run(process.argv[2]).catch(() => {
    console.error("Live check failed during", stage);
    process.exitCode = 1;
});
