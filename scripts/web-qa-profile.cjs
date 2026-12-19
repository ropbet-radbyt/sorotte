// Keep site storage in a dedicated Brave profile. Never export browser state.
const fs = require("node:fs");
const path = require("node:path");
const { chromium } = require("../crates/sorotte-web/node_modules/playwright");
const origin = "http://127.0.0.1:8090";
const base = path.join(process.env.LOCALAPPDATA || require("node:os").homedir(), "Sorotte", "WebQA");
const settings = path.join(base, "target.json");

function options(headless = true) {
    return {
        executablePath: process.env.BRAVE || path.join(process.env.PROGRAMFILES, "BraveSoftware/Brave-Browser/Application/brave.exe"),
        headless, serviceWorkers: "block", args: ["--mute-audio", "--disable-gpu"],
    };
}

async function checkGateway(server) {
    const response = await fetch(origin + "/desktop-server", { redirect: "error", signal: AbortSignal.timeout(5000) });
    if (!response.ok || !server || server === "local" || await response.text() !== server) {
        throw Error("Unexpected gateway");
    }
}

// Hosted tests are a separate opt-in. Pin the site and reject redirects
// before opening any saved profile or selecting media from disk.
async function checkHosted(site) {
    const url = new URL(site);
    if (url.protocol !== "https:" || url.origin !== site) throw Error("Expected a canonical HTTPS origin");
    const response = await fetch(site + "/", { redirect: "error", signal: AbortSignal.timeout(10000) });
    if (!response.ok || !response.headers.get("content-security-policy")?.includes("wss://" + url.host) ||
        !(await response.text()).includes('name="sorotte-player"')) throw Error("Unexpected hosted gateway");
}

async function profile(headless = true) {
    return chromium.launchPersistentContext(path.join(base, "Brave"), options(headless));
}

async function setup(server, folder) {
    const saved = fs.existsSync(settings) ? JSON.parse(fs.readFileSync(settings)) : {};
    // A new destination must be given its own approved folder explicitly.
    if (server === "--hosted") {
        server = saved.hosted;
        folder = saved.hostedFolder;
    } else if (!server && !folder) {
        server = saved.server;
        folder = saved.folder;
    }
    const hosted = server?.startsWith("https://");
    const site = hosted ? server : origin;
    if (!server || !folder || !path.isAbsolute(folder) || !fs.statSync(folder).isDirectory()) throw Error("Invalid target");
    if (hosted) await checkHosted(site);
    else await checkGateway(server);
    fs.mkdirSync(base, { recursive: true });
    if (hosted) Object.assign(saved, { hosted: site, hostedFolder: folder });
    else Object.assign(saved, { server, folder });
    fs.writeFileSync(settings, JSON.stringify(saved), { mode: 0o600 });
    console.log("Saved QA target. Opening dedicated Brave profile.");
    const context = await profile(false);
    try {
        const page = context.pages()[0] || await context.newPage();
        // Optional exact desktop preference. Compare the ID privately. Never
        // choose a server by position or overwrite a saved browser selection.
        const preferred = process.env.WEB_QA_PLEX_MACHINE;
        let choice;
        if (preferred) page.on("response", response => {
            if (!response.url().startsWith("https://plex.tv/api/v2/resources?") ||
                response.request().method() !== "GET") return;
            choice = response.json().then(resources => {
                const match = resources.find(server => server.clientIdentifier === preferred);
                if (match && resources.filter(s => s.name === match.name).length === 1) return match.name;
            }).catch(() => undefined);
        });
        await page.goto(site);
        if (new URL(page.url()).origin !== site) throw Error("Unexpected site");
        await page.click("#manageSources");
        await page.click("#configurePlex");
        await page.waitForSelector("#linkPlex:visible, #servers:visible, #retryPlex:visible");
        if (await page.isVisible("#linkPlex")) {
            await page.check("#rememberPlex");
            await page.click("#linkPlex");
            await page.click("#authorize");
        }
        console.log("Waiting for Plex approval and a saved server selection.");
        await page.waitForFunction(() => document.querySelector("#servers").options.length > 0,
            null, { timeout: 900000, polling: 500 });
        if (!await page.inputValue("#servers") && choice) {
            const label = await choice;
            if (label && await page.locator("#servers option").evaluateAll(
                (options, name) => options.some(o => o.label === name), label)) {
                await page.selectOption("#servers", { label });
                console.log("Matched desktop Plex server ID.");
            }
        }
        console.log("Plex connected. Select a server in the Sorotte tab if prompted.");
        await page.waitForFunction(() => {
            const list = document.querySelector("#servers");
            return list.value && document.querySelector("#plexStorage").textContent.startsWith("Signed in on this browser.");
        }, null, { timeout: 1800000, polling: 500 });
        // Wait for the IndexedDB transaction without exporting login data.
        await page.waitForFunction(async () => {
            const db = await new Promise((resolve, reject) => {
                const request = indexedDB.open("sorotte-plex");
                request.onsuccess = () => resolve(request.result);
                request.onerror = reject;
            });
            try {
                return await new Promise((resolve, reject) => {
                    const request = db.transaction("plex").objectStore("plex").get("login");
                    request.onsuccess = () => resolve(Boolean(request.result?.machine));
                    request.onerror = reject;
                });
            } finally { db.close(); }
        });
        await page.reload();
        await page.waitForFunction(() => document.querySelector("#servers").value !== "");
        console.log("Plex sign-in and server selection restored.");
    } finally { await context.close(); }
}

module.exports = { origin, options, checkGateway, checkHosted, profile, settings };
if (require.main === module) {
    setup(...process.argv.slice(2)).catch(() => {
        console.error("Setup incomplete. Check the site, target, folder, Brave and Plex authorization.");
        process.exitCode = 1;
    });
}
