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
    async function sample(page) {
        if (await page.isVisible("#resume")) await page.click("#resume");
        return clock(page);
    }
    async function together(label, state, target) {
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
        }, 18000);
        console.log(label, samples.at(-1));
    }
    try {
        if (attach) {
            const peer = await attach(first);
            command = peer.command;
            peer.desktop.stdin.write("qas " + link + "\n");
            await ready(first);
            const prop = key => command("get_property", key).catch(() => null);
            await until("mpv stream with a playable start (check the stream helper and provider access)", async () => {
                const position = await prop("time-pos");
                return (await prop("path"))?.includes(videoId) && await prop("duration") > 20 &&
                    Number.isFinite(position) && position < 1 && !await prop("seeking") &&
                    await prop("demuxer-cache-duration") > 2;
            }, 30000);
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
        assert.deepEqual(errors, []);
    } finally {
        fs.writeFileSync(path.join(output, "positions.json"), JSON.stringify(samples, null, 2));
    }
}

module.exports = { check };
