// Explicit live checks only. Public video, throwaway accounts and a local room.
// Never dump the extractor output, which may include signed media URLs.
const assert = require("node:assert/strict");
const path = require("node:path");
const fs = require("node:fs");

const videoId = "aqz-KE-bpKQ"; // Blender Foundation's Big Buck Bunny
const link = "https://youtu.be/" + videoId;
const clock = page => page.evaluate(() => ({
    time: Number(document.getElementById("position").value),
    state: document.getElementById("status").textContent,
}));

async function check({ url, newPage, until, output, attach }) {
    const samples = [];
    const errors = [];
    const guest = async (name, width) => {
        const page = await newPage({ viewport: { width, height: 900 } });
        page.on("pageerror", error => errors.push(error.name));
        await page.goto(url + "/#room=Screening&server=local");
        await page.waitForSelector("#connect:enabled");
        assert.equal(await page.inputValue("#roomServer"), "local");
        await page.fill("#name", name);
        await page.click("#connect");
        await page.waitForSelector("#session");
        return page;
    };
    const ready = async page => {
        await page.waitForSelector("#youtubePlayer");
        await page.waitForSelector("#toggle:enabled");
        assert(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth));
    };
    const first = await guest("First", 1280);
    let second, command;
    let embeds = 0;
    first.on("framenavigated", frame => {
        if (frame.url().startsWith("http://sorotte-player.localhost:")) embeds++;
    });
    // Keep only transfer totals. Neither signed URLs nor response bodies
    // belong in a failure report. A successful status alone may be empty.
    const transfers = {};
    let seekingBeyondBuffer = false;
    if (attach && process.env.WEB_TEST_LONG_SEEK === "1") {
        first.on("requestfinished", async request => {
            const url = new URL(request.url());
            if (!url.hostname.endsWith(".googlevideo.com") || url.pathname !== "/videoplayback") return;
            const phase = !seekingBeyondBuffer ? "opening" : embeds > 1 ? "reload" : "seek";
            const total = transfers[phase] ??= { completed: 0, bytes: 0, unknownSize: 0 };
            total.completed++;
            const size = await request.sizes().catch(() => null);
            if (size?.responseBodySize >= 0) total.bytes += size.responseBodySize;
            else total.unknownSize++;
        });
    }
    async function sample(page) {
        if (await page.isVisible("#retryYoutube") && await page.isVisible("#empty")) {
            throw Error("YouTube playback failed in the browser after " + embeds + " player load(s)");
        }
        if (await page.isVisible("#resume")) await page.click("#resume");
        return clock(page);
    }
    async function together(label, state, target, timeout = 18000) {
        let baseline;
        await until(label, async () => {
            const a = await sample(first);
            const b = second ? await sample(second) : {
                time: await command("get_property", "time-pos"),
                state: (await command("get_property", "pause")) ? "Paused" : "Playing",
            };
            const difference = Math.abs(a.time - b.time);
            samples.push({ label, a, b, difference });
            if (!Number.isFinite(b.time) || a.state !== state || b.state !== state ||
                difference > (state === "Playing" ? 0.65 : 0.35) ||
                (target !== undefined && Math.abs(a.time - target) > 0.45)) {
                baseline = undefined;
                return false;
            }
            baseline ??= { at: performance.now(), a, b };
            return state === "Paused" ? performance.now() - baseline.at > 400 :
                a.time - baseline.a.time > 1.5 && b.time - baseline.b.time > 1.5;
        }, timeout);
        console.log(label, samples.at(-1));
    }
    try {
        if (attach) {
            const peer = await attach(first);
            command = peer.command;
            peer.desktop.stdin.write("qas " + link + "\n");
            await ready(first);
            const prop = key => command("get_property", key).catch(() => null);
            // Keep only evidence about startup. mpv's raw path and extractor
            // output can contain credentials, even for a public video.
            const startup = { selected: false, durationKnown: false, positionKnown: false, atStart: false, settled: false, earlyEof: false };
            try {
                await until("mpv stream with a playable start", async () => {
                    const position = await prop("time-pos");
                    const selected = !!(await prop("path"))?.includes(videoId);
                    const durationKnown = await prop("duration") > 20;
                    const seeking = await prop("seeking");
                    startup.earlyEof ||= selected && await prop("eof-reached") === true;
                    startup.selected ||= selected;
                    startup.durationKnown ||= durationKnown;
                    startup.positionKnown ||= Number.isFinite(position);
                    startup.atStart ||= Number.isFinite(position) && position < 1;
                    startup.settled ||= Number.isFinite(position) && position < 1 && seeking === false;
                    return selected && durationKnown && Number.isFinite(position) && position < 1 && !seeking &&
                        await prop("demuxer-cache-duration") > 2;
                }, 30000);
                // Only recovery loads request a format probe. Never print the
                // option map itself, which may contain access credentials.
                const options = await prop("options/ytdl-raw-options");
                startup.recovered = Object.hasOwn(options ?? {}, "check-formats");
                assert(Object.hasOwn(options ?? {}, "ignore-config"));
            } finally {
                fs.writeFileSync(path.join(output, "startup.json"), JSON.stringify(startup, null, 2));
                console.log("mpv startup observations", startup);
            }
        } else {
            await first.click("#empty .youtube");
            await first.fill("#youtubeUrl", link);
            await first.click("#youtubeForm button");
            await ready(first);
            await first.click("#ahead");
            await until("cued position", async () => Math.abs((await sample(first)).time - 10) < 0.2);
        }
        await first.click("#toggle");
        await until("first player starts", async () => {
            const { time, state } = await sample(first);
            return state === "Playing" && time > (attach ? 1 : 11);
        }, 18000);
        if (!attach) {
            second = await guest("Second", 390);
            await ready(second);
        }
        await together("playing together", "Playing");
        await first.screenshot({ path: path.join(output, "playing.png") });
        if (attach) await command("set_property", "pause", true);
        else await second.click("#toggle");
        await together("peer pause", "Paused");
        const before = samples.at(-1).a.time;
        await first.click("#ahead");
        await together("paused seek", "Paused", before + 10);
        if (attach) await command("set_property", "pause", false);
        else await first.click("#toggle");
        await together("resume", "Playing");
        if (attach && process.env.WEB_TEST_LONG_SEEK === "1") {
            // Seek beyond mpv's initial cache and verify both clocks advance.
            seekingBeyondBuffer = true;
            await first.locator("#position").fill("120");
            await until("seek beyond the initial buffer", async () => {
                const a = await sample(first);
                const b = await command("get_property", "time-pos");
                samples.push({ label: "long seek", a, b: { time: b } });
                return a.time >= 119 && b >= 119 && a.time < 145 && b < 145;
            }, 25000);
            // A recovered viewer may need time for the desktop's gradual
            // correction. Keep the same drift and advancement requirements.
            await together("playback after long seek", "Playing", undefined, 60000);
        }
        assert.deepEqual(errors, []);
    } finally {
        console.log("First viewer's YouTube player loads", embeds);
        if (seekingBeyondBuffer) console.log("Completed browser media transfers", transfers);
        fs.writeFileSync(path.join(output, "positions.json"), JSON.stringify(samples, null, 2));
    }
}

module.exports = { check };
