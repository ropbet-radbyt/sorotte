// Media sources in an isolated Chromium profile. All accounts, files and
// network replies in these checks are synthetic.
const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");

// The session appears before the initial roster. A file chosen without a
// confirmed roster is intentionally restricted to local playback. Playwright
// can bypass the disabled picker by writing directly to its hidden input.
async function chooseFiles(page, files) {
    await page.waitForSelector("#choose:enabled, #replace:enabled", { state: "attached" });
    await page.setInputFiles("#file", files);
}

async function dropFolder(page, folder) {
    const box = await page.locator("#folderDrop").boundingBox();
    const cdp = await page.context().newCDPSession(page);
    try {
        for (const type of ["dragEnter", "dragOver", "drop"]) {
            await cdp.send("Input.dispatchDragEvent", {
                type, x: box.x + box.width / 2, y: box.y + box.height / 2,
                data: { items: [], files: [folder], dragOperationsMask: 1 },
            });
        }
    } finally { await cdp.detach(); }
}

async function dropFixture(url, context, output) {
    const folder = path.join(output, "Dropped");
    fs.mkdirSync(path.join(folder, "Season"), { recursive: true });
    // Chromium splits directory reads into batches of at most 100 entries.
    for (let i = 0; i < 123; i++) fs.writeFileSync(path.join(folder, i + ".mkv"), "");
    fs.writeFileSync(path.join(folder, "Season", "nested.mp4"), "");
    fs.writeFileSync(path.join(folder, "notes.txt"), "");
    const page = await context.newPage();
    await page.goto(url, { waitUntil: "networkidle" });
    await page.click("#manageSources");
    await page.locator("#sources").screenshot({ path: path.join(output, "media-sources.png") });
    const requests = [];
    page.on("request", req => requests.push(req.method()));
    await dropFolder(page, folder);
    await page.getByText("124 videos · Saved", { exact: true }).waitFor();
    assert.deepEqual(requests, []);
    await page.reload();
    await page.click("#manageSources");
    // Whether a real restored handle needs another click is browser policy.
    await page.locator("#folders li").filter({ hasText: "Dropped" }).waitFor();
    await page.getByRole("button", { name: "Remove" }).click();
    await page.locator("#folders li").waitFor({ state: "detached" });
    await page.uncheck("#rememberFolder");
    await dropFolder(page, folder);
    await page.getByText("124 videos · This tab", { exact: true }).waitFor();
    await page.reload();
    await page.click("#manageSources");
    await page.waitForFunction(() => document.querySelector("#serverInfo").textContent.length);
    assert.equal(await page.locator("#folders li").count(), 0);

    // Even with the picker flag on, Brave must not block on the drop API.
    await page.addInitScript(() => {
        Object.defineProperty(navigator, "brave", { value: {} });
        Object.defineProperty(DataTransferItem.prototype, "getAsFileSystemHandle", {
            value() { window.usedDropHandle = true; return new Promise(() => {}); }, configurable: true,
        });
    });
    await page.reload();
    await page.click("#manageSources");
    await dropFolder(page, folder);
    await page.getByText("124 videos · This tab", { exact: true }).waitFor();
    assert(!await page.evaluate(() => window.usedDropHandle));
    assert(await page.locator("#addFolder").isVisible());
    await page.click("#configurePlex");
    await page.waitForSelector("#library");
    // Exercise the directory entry API on a browser with no handle support.
    await page.addInitScript(() => {
        Object.defineProperty(window, "showDirectoryPicker", { value: undefined });
        Object.defineProperty(DataTransferItem.prototype, "getAsFileSystemHandle", {
            value: undefined, configurable: true,
        });
    });
    await page.setViewportSize({ width: 390, height: 820 });
    await page.reload();
    await page.click("#manageSources");
    assert(await page.locator("#addFolder").isHidden());
    await page.click("#braveHelp summary");
    assert.match(await page.innerText("#braveHelp"), /brave:\/\/flags\/#file-system-access-api/);
    assert(await page.locator("#sources").evaluate(d => d.scrollWidth <= d.clientWidth));
    await page.screenshot({ path: path.join(output, "brave-help.png") });
    await page.click("#braveHelp summary");
    await dropFolder(page, folder);
    await page.getByText("124 videos · This tab", { exact: true }).waitFor();
    await page.click("#alternatePicker summary");
    assert.match(await page.innerText("#alternatePicker"), /Upload/);
    await page.getByRole("button", { name: "Remove" }).click();
    await page.setInputFiles("#directory", folder);
    await page.getByText("124 videos · This tab", { exact: true }).waitFor();
    await page.close();
    console.log("Saved and temporary drops, multi-batch subfolders, Brave help and tab picker passed.");
}

async function plexLoginFixture(url, context, output, restart) {
    let pins = 0, status = 200, machineIds = ["one", "two"], discoveries = 0;
    let client;
    const requests = [];
    const headers = { "Access-Control-Allow-Origin": "*", "Access-Control-Allow-Headers": "*",
        "Access-Control-Allow-Methods": "GET, POST, OPTIONS" };
    const fixture = async route => {
        const request = route.request();
        if (request.method() === "OPTIONS") return route.fulfill({ status: 204, headers });
        const endpoint = new URL(request.url()).pathname;
        const respond = json => route.fulfill({ json, headers });
        if (endpoint === "/api/v2/pins") {
            pins++;
            client = request.headers()["x-plex-client-identifier"];
            return respond({ id: 1, code: "mock-pin" });
        }
        if (endpoint === "/api/v2/pins/1") return respond({ authToken: "mock-account-secret" });
        if (endpoint !== "/api/v2/resources" || request.headers()["x-plex-token"] !== "mock-account-secret" ||
            request.headers()["x-plex-client-identifier"] !== client) return route.abort();
        discoveries++;
        if (status !== 200) return route.fulfill({ status, headers, body: "" });
        return respond(machineIds.map(id => ({ provides: "server", clientIdentifier: id,
            name: "Server " + id, accessToken: "mock-server-secret-" + discoveries,
            connections: [{ uri: "https://fixture.plex.direct:32400" }] })));
    };
    const newTab = async () => {
        const page = await context.newPage();
        await page.route("https://**/*", fixture);
        page.on("websocket", ws => ws.on("framesent", frame => requests.push(frame.payload)));
        await page.goto(url + "/#room=SavedLogin");
        return page;
    };
    const manage = async page => {
        await page.click("#manageSources");
        await page.click("#configurePlex");
    };
    let page = await newTab();
    await manage(page);
    await page.locator("#linkPlex").waitFor();
    await page.locator("#library").screenshot({ path: path.join(output, "plex-sign-in.png") });
    assert(await page.isChecked("#rememberPlex"));
    await page.click("#linkPlex");
    await page.selectOption("#servers", { label: "Server two" });
    await page.waitForFunction(async () => (await (await import("/storage.js")).readPlex())?.machine === "two");
    assert(await page.evaluate(async () => {
        const db = await new Promise(resolve => { const q = indexedDB.open("sorotte-plex"); q.onsuccess = () => resolve(q.result); });
        const row = await new Promise(resolve => {
            const q = db.transaction("plex").objectStore("plex").get("login");
            q.onsuccess = () => resolve(q.result);
        });
        db.close();
        return row.key.extractable === false && row.encrypted instanceof ArrayBuffer &&
            !/mock-|plex\.direct/.test(JSON.stringify([row, localStorage, sessionStorage]));
    }));
    await page.click("#closePlex");
    await page.click("#closeSources");
    await page.click("#connect");
    await page.waitForSelector("#session");
    await page.click("#leave");
    await page.click("#manageSources");
    assert.match(await page.innerText("#serverInfo"), /Server two/);
    // Reopen the same origin in a fresh browser process. Both the Web Crypto
    // key and a real origin-private directory handle must survive on disk.
    await page.evaluate(async () => {
        const root = await navigator.storage.getDirectory();
        const folder = await root.getDirectoryHandle("SavedShows", { create: true });
        await folder.getFileHandle("Episode.mkv", { create: true });
        window.showDirectoryPicker = async () => folder;
    });
    await page.click("#addFolder");
    await page.locator("#folders").getByText("1 video").waitFor();
    machineIds.reverse();
    context = await restart();
    page = await newTab();
    await page.click("#manageSources");
    await page.locator("#folders li").filter({ hasText: "SavedShows" }).getByText("1 video").waitFor();
    await page.click("#configurePlex");
    await page.waitForSelector("#search");
    assert.equal(await page.locator("#servers option:checked").innerText(), "Server two");
    assert.equal(pins, 1);
    assert.equal(discoveries, 2);
    status = 503;
    await page.reload();
    await manage(page);
    await page.waitForSelector("#retryPlex");
    status = 200;
    machineIds = ["one"];
    await page.click("#retryPlex");
    await page.waitForSelector("#search");
    assert.equal(await page.inputValue("#servers"), "");
    assert.equal(pins, 1);
    const other = await newTab();
    await manage(other);
    await other.waitForSelector("#search");
    await page.click("#unlink");
    await other.waitForSelector("#linkPlex");
    await other.close();
    await page.reload();
    await manage(page);
    await page.waitForSelector("#linkPlex");
    await page.uncheck("#rememberPlex");
    await page.click("#linkPlex");
    await page.waitForSelector("#search");
    await page.reload();
    await manage(page);
    await page.waitForSelector("#linkPlex");
    await page.check("#rememberPlex");
    await page.click("#linkPlex");
    await page.waitForSelector("#search");
    status = 401;
    await page.reload();
    await manage(page);
    await page.waitForSelector("#linkPlex:enabled");
    assert.equal(await page.evaluate(async () => (await import("/storage.js")).readPlex()), null);
    assert(!/mock-|plex\.direct/.test(requests.join("")));
    await page.close();
    console.log("Plex login restore, server choice, retry, cross-tab disconnect, opt-out and expired login passed.");
}

async function braveDrop(url, context, output) {
    const folder = path.join(output, "BraveDrop");
    fs.mkdirSync(folder);
    fs.writeFileSync(path.join(folder, "Sample.webm"), "");
    const page = await context.newPage();
    await page.goto(url);
    assert(await page.evaluate(() => !!navigator.brave), "Expected a real Brave profile");
    await page.click("#manageSources");
    await page.waitForSelector("#braveHelp");
    await dropFolder(page, folder);
    await page.getByText("1 video · This tab", { exact: true }).waitFor();
    await page.screenshot({ path: path.join(output, "brave-drop.png") });
    await page.reload();
    await page.click("#manageSources");
    await page.waitForFunction(() => document.querySelector("#serverInfo").textContent.length);
    assert.equal(await page.locator("#folders li").count(), 0);
    await page.close();
}

module.exports = { chooseFiles, dropFixture, dropFolder, plexLoginFixture, braveDrop };
