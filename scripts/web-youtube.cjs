// Exercise Sorotte's real browser, native CLI, mpv and room server without
// relying on YouTube availability or sending synthetic links to YouTube.
const assert = require("node:assert/strict");

function installPlayer() {
    class Player {
        constructor(element, { videoId, events }) {
            this.id = videoId;
            this.element = document.getElementById(element);
            this.element.title = "Sample " + videoId;
            this.seconds = 0;
            this.state = 5;
            if (videoId === "FixtureWait") this.blockOnce = events.onAutoplayBlocked;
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
        seekTo(seconds) { this.seconds = seconds; this.started = performance.now(); }
    }
    window.YT = { Player };
    window.onYouTubeIframeAPIReady();
}

async function mockPlayer(page) {
    await page.route("https://www.youtube.com/iframe_api", route => route.fulfill({
        contentType: "text/javascript", body: "(" + installPlayer.toString() + ")();",
    }));
}

async function browserFixture(url, newPage, until) {
    const join = async name => {
        const page = await newPage();
        await mockPlayer(page);
        await page.goto(url + "/#room=Cued");
        await page.fill("#name", name);
        await page.click("#connect");
        await page.waitForSelector("#session");
        return page;
    };
    const a = await join("Owner");
    await a.click("#empty .youtube");
    await a.fill("#youtubeUrl", "https://www.youtube.com/shorts/FixtureWait");
    await a.click("#youtubeForm button");
    await a.click("#ahead:enabled");
    const position = async page => Number(await page.inputValue("#position"));
    await until("initial seek", async () => await position(a) === 10);
    const b = await join("Late");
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
    await a.close();
    await b.close();
    console.log("Paused YouTube join, blocked autoplay, independent enable and catch-up passed.");
}

async function youtubeFixture(page, desktop, command, until) {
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
    desktop.stdin.write("qas https://youtu.be/FixtureOne1\n");
    await page.locator("#title").getByText("Sample FixtureOne1").waitFor();
    const wrapper = page.frames().find(frame => new URL(frame.url()).hostname === "sorotte-player.localhost");
    assert(wrapper);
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
    await until("mpv ready for YouTube", async () =>
        (await page.locator("#people li").filter({ hasText: "Desktop" }).innerText()).includes("FixtureTwo2") &&
        await command("get_property", "pause"));
    await page.click("#toggle");
    await until("YouTube playing with mpv", async () =>
        (await page.innerText("#status")) === "Playing" && !(await command("get_property", "pause")) &&
        await current() > 1.5 && Math.abs(await current() - await command("get_property", "time-pos")) < 0.7);
    await command("set_property", "pause", true);
    await until("desktop paused YouTube", async () => await page.innerText("#status") === "Paused");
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
