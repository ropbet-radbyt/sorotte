// Exercise Sorotte's real browser, native CLI, mpv and room server without
// relying on YouTube availability or sending synthetic links to YouTube.
const assert = require("node:assert/strict");

function installPlayer(attempt) {
    class Player {
        constructor(element, { videoId, events, playerVars }) {
            window.playerVars = playerVars;
            this.id = videoId;
            this.element = document.getElementById(element);
            this.element.title = "Sample " + videoId;
            this.seconds = 0;
            this.state = 5;
            if (videoId === "FixtureWait" && attempt === 1) this.blockOnce = events.onAutoplayBlocked;
            queueMicrotask(() => videoId === "FixtureFail" ? events.onError({ data: 150 }) : events.onReady());
        }
        getVideoUrl() { return "https://www.youtube.com/watch?v=" + this.id; }
        getIframe() { return this.element; }
        getDuration() { return 50; }
        getPlayerState() { return this.state; }
        getCurrentTime() { return this.seconds + (this.state === 1 ? (performance.now() - this.started) / 1000 : 0); }
        getVideoLoadedFraction() { return this.state === 5 ? 0 : 1; }
        getPlaybackRate() { return 1; }
        getAvailablePlaybackRates() { return [1]; }
        setPlaybackRate() {}
        setVolume() {}
        unMute() {}
        mute() {}
        loadVideoById({ startSeconds }) { this.seconds = startSeconds; this.playVideo(); }
        playVideo() {
            (window.startPositions ??= []).push(this.seconds);
            if (this.stalled || this.id === "FixtureStop") {
                this.state = 3;
                return;
            }
            if (this.blockOnce) {
                window.awaitingRetry = true;
                this.blockOnce();
                this.blockOnce = null;
                return;
            }
            window.awaitingRetry = false;
            this.started = performance.now();
            this.state = 1;
        }
        pauseVideo() {
            if (window.awaitingRetry) window.interruptedCue = true;
            this.seconds = this.getCurrentTime();
            this.state = 2;
        }
        seekTo(seconds) {
            this.seconds = seconds;
            this.started = performance.now();
            if (window.stallSeek) {
                this.stalled = true;
                this.state = 3;
            }
        }
    }
    window.YT = { Player };
    window.onYouTubeIframeAPIReady();
}

async function mockPlayer(page, waitForApi) {
    let attempts = 0;
    await page.route("https://www.youtube.com/iframe_api", async route => {
        if (waitForApi) await waitForApi();
        await route.fulfill({
            contentType: "text/javascript", body: "(" + installPlayer.toString() + ")(" + ++attempts + ");",
        });
    });
    return () => attempts;
}

async function browserFixture(url, newPage, until) {
    const join = async (name, room = "Cued", waitForApi) => {
        const page = await newPage();
        page.embedLoads = await mockPlayer(page, waitForApi);
        await page.goto(url + "/#room=" + room);
        await page.fill("#name", name);
        await page.click("#connect");
        await page.waitForSelector("#session");
        return page;
    };
    const position = async page => Number(await page.inputValue("#position"));

    // Drive the adapter without a running room clock. A zero cue must replace
    // the blocked ten-second start, even when no time has elapsed.
    const exact = await join("Exact", "ExactRewind");
    await exact.evaluate(async () => {
        const { createYouTube } = await import("/youtube.js");
        window.cued = createYouTube("FixtureWait", {
            loaded() {}, title() {}, sample() {}, playing() {},
            blocked() { window.cueBlocked = true; },
            error(message) { throw new Error(message); },
        });
        window.cued.currentTime = 10;
    });
    await until("player is visible for the exact rewind", () => exact.evaluate(async () => {
        if (!window.cued.duration) return false;
        try {
            await window.cued.play();
            return true;
        } catch (error) {
            if (error.name !== "NotAllowedError") throw error;
            return false;
        }
    }));
    await exact.waitForFunction(() => window.cueBlocked);
    await exact.evaluate(async () => {
        window.cued.currentTime = 0;
        await window.cued.play();
    });
    const exactFrame = exact.frame({ url: /sorotte-player\.localhost/ });
    await exactFrame.waitForFunction(() => window.startPositions.length > 1);
    assert.deepEqual(await exactFrame.evaluate(() => window.startPositions), [10, 0]);
    await exact.close();

    const rewind = await join("Rewind", "BlockedRewind");
    await rewind.click("#empty .youtube");
    await rewind.fill("#youtubeUrl", "https://youtu.be/FixtureWait");
    await rewind.click("#youtubeForm button");
    await rewind.click("#ahead:enabled");
    await until("cue before blocked playback", async () => await position(rewind) === 10);
    await rewind.click("#toggle");
    await rewind.waitForSelector("#resume:visible");
    const wrapper = rewind.frame({ url: /sorotte-player\.localhost/ });
    assert.equal(await wrapper.evaluate(() => window.startPositions[0]), 10);
    await rewind.click("#toggle");
    await until("paused after blocked autoplay", async () => await rewind.innerText("#toggle") === "Play");
    await rewind.locator("#position").fill("0");
    await until("rewind a blocked YouTube cue to zero", async () =>
        (await rewind.innerText("#clock")).startsWith("00:00") && await rewind.innerText("#status") === "Paused", 3000);
    // The playing clock includes network delay compensation. Its position
    // can exceed the wall time since Play, even after an exact rewind.
    const roomPosition = () => rewind.evaluate(async () => {
        const core = await (await import("/core.js")).loadCore();
        return core.room_position(performance.now() / 1000);
    });
    assert.equal(await roomPosition(), 0, "the paused room must rewind to zero");
    await rewind.click("#toggle");
    await wrapper.waitForFunction(() => window.startPositions.length > 1);
    const start = await wrapper.evaluate(() => window.startPositions[1]);
    const room = await roomPosition();
    assert(start >= 0 && start <= room && start < 3, `retry started at ${start}s with room at ${room}s`);
    await until("play from the start after a blocked cue", async () =>
        await rewind.innerText("#status") === "Playing" && await position(rewind) < 3, 4000);
    await rewind.close();

    const a = await join("Owner");
    await a.click("#empty .youtube");
    await a.fill("#youtubeUrl", "https://www.youtube.com/shorts/FixtureWait");
    await a.click("#youtubeForm button");
    await a.click("#ahead:enabled");
    await until("initial seek", async () => await position(a) === 10);
    // Hold the second viewer before the embed is ready. The room must
    // reject a start privately, preserve the seek, and require a fresh Play.
    let releaseApi;
    const loading = new Promise(resolve => { releaseApi = resolve; });
    let waiting = false;
    const b = await join("Late", "Cued", () => { waiting = true; return loading; });
    await until("second viewer loading", () => waiting);
    await a.click("#toggle");
    await a.locator("#notice").getByText(/Press Play again when everyone has loaded/).waitFor();
    assert.equal(await a.innerText("#toggle"), "Play");
    assert.equal(await position(a), 10);
    releaseApi();
    await until("late paused join", async () => await position(b) === 10 &&
        await b.innerText("#status") === "Paused");
    await a.click("#toggle");
    for (const page of [a, b]) await page.waitForSelector("#resume:visible");
    await a.click("#resume");
    await until("one viewer playing", async () => await position(a) > 12);
    assert(await b.isVisible("#resume"));
    await b.click("#resume");
    await until("autoplay recovery catches up", async () => await position(b) > 13 &&
        Math.abs(await position(a) - await position(b)) < 0.6);
    for (const page of [a, b]) {
        const wrapper = page.frame({ url: /sorotte-player\.localhost/ });
        assert.equal(await wrapper.evaluate(() => !!window.interruptedCue), false);
    }
    await b.click("#toggle");
    await until("pause reaches both browsers", async () => await a.innerText("#status") === "Paused" &&
        await b.innerText("#status") === "Paused");
    // An iframe may report the exact target while no frames arrive.
    // The healthy peer must keep playing and only the stalled tab reloads.
    await a.frame({ url: /sorotte-player\.localhost/ }).evaluate(() => { window.stallSeek = true; });
    await b.click("#toggle");
    await until("peer resumes", async () => await b.innerText("#status") === "Playing");
    await b.locator("#position").fill("25");
    await until("stalled target", async () => await a.innerText("#status") === "Buffering" &&
        await position(a) >= 24);
    await until("stalled viewer catches up to moving peer", async () =>
        a.embedLoads() === 2 && await a.innerText("#status") === "Playing" &&
        await position(a) > 32 && Math.abs(await position(a) - await position(b)) < 0.6, 15000);
    assert.equal(b.embedLoads(), 1);
    assert.equal(await a.locator("#items button").count(), 1);
    await b.close();

    await a.locator(".youtube:visible").first().click();
    await a.fill("#youtubeUrl", "https://youtu.be/FixtureStop");
    await a.click("#youtubeForm button");
    await a.locator("#items button").nth(1).click();
    await a.locator("#title").getByText("Sample FixtureStop").waitFor();
    await a.waitForSelector("#toggle:enabled");
    await until("persistent failure fixture is cued", async () => await a.innerText("#toggle") === "Play");
    await a.click("#toggle");
    await a.locator("#notice").getByText(/YouTube stopped/).waitFor({ timeout: 20000 });
    assert(await a.isVisible("#retryYoutube"));
    assert.equal(a.embedLoads(), 4);
    await a.close();
    console.log("YouTube stall recovery and bounded persistent failure passed.");
    console.log("Paused YouTube join, blocked autoplay, independent enable and catch-up passed.");
}

async function youtubeFixture(page, desktop, command, until, record) {
    await mockPlayer(page);
    const url = new URL(page.url());
    assert.equal((await fetch(url.origin + "/youtube-player")).status, 403);
    const add = async link => {
        await page.click("#playlist .youtube");
        await page.fill("#youtubeUrl", link);
        await page.click("#youtubeForm button");
    };
    await command("set_property", "pause", true);
    await until("paused before YouTube", async () => await page.innerText("#toggle") === "Play");
    desktop.stdin.write("qas https://www.youtube.com/watch?v=FixtureOne1&list=RDFixtureOne1&start_radio=1\n");
    await page.locator("#title").getByText("Sample FixtureOne1").waitFor();
    await until("desktop recovers a failed Radio open before file-loaded", async () =>
        await command("get_property", "path").catch(() => null) === "https://www.youtube.com/watch?v=FixtureOne1" &&
        await command("get_property", "user-data/sorotte-test-first-opens").catch(() => null) === 2 &&
        await command("get_property", "duration").catch(() => null) > 0);
    assert(Object.hasOwn(await command("get_property", "options/ytdl-raw-options"), "check-formats"));
    const wrapper = page.frames().find(frame => new URL(frame.url()).hostname === "sorotte-player.localhost");
    assert(wrapper);
    assert.deepEqual(await wrapper.evaluate(() => {
        const { controls, hl, cc_lang_pref, cc_load_policy } = window.playerVars;
        return [controls, hl, cc_lang_pref, cc_load_policy];
    }), [1, "en", "en", 1]);
    assert.equal(await wrapper.evaluate(() => {
        try { return !!parent.document; } catch { return false; }
    }), false);
    await add("https://youtube.com/watch?v=FixtureOne1");
    await page.locator("#youtubeError").getByText(/already/).waitFor();
    await page.click("#closeYoutube");
    await add("https://youtu.be/FixtureTwo2?si=private&list=private");
    await page.locator("#items button").nth(2).click();
    await page.locator("#title").getByText("Sample FixtureTwo2").waitFor();
    await until("web YouTube link on desktop", async () =>
        await command("get_property", "path") === "https://www.youtube.com/watch?v=FixtureTwo2");
    await page.waitForSelector("#toggle:enabled");
    const current = async () => Number(await page.inputValue("#position"));
    const sample = async () => {
        const prop = key => command("get_property", key).catch(() => null);
        const [position, attempt, eof, paused, browser] = await Promise.all([
            prop("time-pos"), prop("user-data/sorotte-test-attempts"), prop("eof-reached"), prop("pause"), current(),
        ]);
        record("mpv", { position, attempt, eof, paused, browser });
        return { position, attempt, eof, browser };
    };
    await until("recovery from unavailable YouTube track", async () => {
        const { position, attempt, eof } = await sample();
        return attempt === 2 && Number.isFinite(position) && position < 1 && eof === false;
    });
    const options = await command("get_property", "options/ytdl-raw-options");
    assert(Object.hasOwn(options, "check-formats"));
    assert.equal(await page.locator("#items button").count(), 3);
    assert((await sample()).browser < 1);
    await until("mpv ready for YouTube", async () =>
        (await page.locator("#people li").filter({ hasText: "Desktop" }).innerText()).includes("FixtureTwo2") &&
        await command("get_property", "pause"));
    await page.click("#toggle");
    await until("YouTube playing with mpv", async () =>
        (await page.innerText("#status")) === "Playing" && !(await command("get_property", "pause")) &&
        await current() > 1.5 && Math.abs(await current() - await command("get_property", "time-pos")) < 0.7);
    await command("seek", 20, "absolute+exact");
    await until("playing mpv seek reaches the embed", async () =>
        await current() >= 19 && await page.innerText("#status") === "Playing" &&
        Math.abs(await current() - await command("get_property", "time-pos")) < 0.65);
    await command("set_property", "pause", true);
    let pausedSince;
    await until("desktop paused YouTube", async () => {
        if (await page.innerText("#status") !== "Paused" || !await command("get_property", "pause") ||
            Math.abs(await current() - await command("get_property", "time-pos")) > 0.35) {
            pausedSince = undefined;
            return false;
        }
        pausedSince ??= performance.now();
        return performance.now() - pausedSince > 400;
    });
    const target = await current() + 10;
    await page.click("#ahead");
    await until("paused YouTube seek on both players", async () =>
        Math.abs(await current() - target) < 0.5 &&
        Math.abs(await command("get_property", "time-pos") - target) < 0.6 &&
        await command("get_property", "pause"));
    await add("https://www.youtube.com/watch?v=FixtureFail");
    await page.locator("#items button").nth(3).click();
    await page.locator("#notice").getByText(/disabled embedded playback/).waitFor();
    assert.equal(await page.locator("#youtubePlayer").count(), 0);
    await page.locator("#items button").first().click();
    await page.waitForSelector("#video:visible");
    await page.waitForSelector("#toggle:enabled");
    assert.equal(await page.locator("#youtubePlayer").count(), 0);
    console.log("Desktop and web YouTube adds, isolated embed, seek, play, pause, denial and return to local passed.");
}

module.exports = { youtubeFixture, browserFixture };
