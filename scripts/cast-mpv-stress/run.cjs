// Run from the workspace root on an interactive Windows desktop.
const fs = require("node:fs");
const path = require("node:path");
const net = require("node:net");
const { spawn } = require("node:child_process");
const { once } = require("node:events");
const { createInterface } = require("node:readline");
const { setTimeout: sleep } = require("node:timers/promises");
const { start } = require("../web-casting.cjs");
const { socket, link, sample, measure, verify, finish } = require("../cast-stress.cjs");
const feed = process.argv.includes("--web-feed");
const fit = feed || process.argv.includes("--fit");
const baseline = process.argv.includes("--baseline");
const id = Date.now();
const dir = path.resolve("target", "mpv-stress-" + (baseline ? "webview-" : "attached-") + id);
const helper = path.join(dir, "helper");
const mpv = process.env.SOROTTE_MPV_SMOKE_BIN || "C:/Program Files/mpv/mpv.exe";
const jobs = [], roots = {}, players = [];
const log = (...args) => console.log(new Date().toISOString(), ...args);
function launch(file, args, env = process.env) {
    const child = spawn(file, args, { env, windowsHide: true, stdio: ["pipe","pipe","inherit"] });
    jobs.push(() => child.kill());
    child.stdin.on("error", () => {});
    return child;
}
function prep() {
    fs.mkdirSync(dir);
    fs.cpSync("target/debug/casting", helper, {recursive:true});
    const host = path.join(helper,"ui","host.js");
    const instrument = fs.readFileSync(path.join(__dirname, "probe.js"), "utf8");
    const js = fs.readFileSync(host, "utf8")
        .replace("skipped++;", "skipped++; stressBusy++;")
        .replace("await frame.copyTo", "stressSubmitted = performance.now(); stressBytes += width*height*4; stressHeight = height; await frame.copyTo");
    if (!js.includes("stressSubmitted")) throw Error("Update instrumentation for host.js");
    const preset = fit ? 'localStorage.setItem("sorotte.cast.Resolution","1080");localStorage.setItem("sorotte.cast.Frame rate","60");' : "";
    fs.writeFileSync(host, preset + sample.toString() + "\n" + instrument + "\n" + js);
}
async function player(name, i) {
    const pipe = "\\\\.\\pipe\\SorotteStress" + id + name;
    const pos = i === 0 ? [1280,0] : [((i-1)%3)*640,720+Math.floor((i-1)/3)*360];
    const child = launch(mpv, ["--no-config","--no-terminal","--no-resume-playback","--load-scripts=no",
        "--no-border","--idle=yes","--force-window=yes","--pause","--mute=no","--no-audio",
        ...(fit ? ["--no-keepaspect-window","--geometry=860x480+" + pos.join("+")] : ["--geometry=640x360+" + pos.join("+")]),
        "--input-ipc-server=" + pipe,
        fit ? "av://lavfi:color=c=blue:size=480x480:rate=30" : "av://lavfi:color=c=black:size=640x360:rate=30"]);
    roots[child.pid] = name + ".mpv";
    for (let n = 0; n < 50; n++) {
        await sleep(100);
        const ipc = net.connect(pipe);
        try { await once(ipc, "connect"); } catch { continue; }
        jobs.push(() => ipc.destroy());
        const pending = new Map();
        let seq = 0;
        createInterface({input:ipc}).on("line", line => {
            const r = JSON.parse(line);
            pending.get(r.request_id)?.(r);
        });
        const cmd = (...command) => new Promise((resolve,reject) => {
            const request_id = ++seq;
            const timer = setTimeout(() => reject(Error("mpv timeout " + name)), 4000);
            pending.set(request_id, r => {
                clearTimeout(timer);
                pending.delete(request_id);
                if (r.error !== "success") reject(Error(name + " " + r.error));
                else resolve(r.data);
            });
            ipc.write(JSON.stringify({command,request_id}) + "\n");
        });
        players.push(async (step = "") => {
            if (step === "key") return cmd("keypress","Ctrl+i");
            // This is a dedicated test player. Only its generated pattern is sampled.
            if (!(await cmd("get_property","pause")) || await cmd("get_property","time-pos") !== 0)
                throw Error("Paused clip moved in " + name);
            const shot = path.join(dir,name+step+".png");
            await cmd("screenshot-to-file",shot,"window");
            if (!fit && !baseline && fs.statSync(shot).size < 10000) throw Error("Blank mpv " + name);
        });
        if (fit && !feed) {
            await sleep(500);
            await players[i]("before");
        }
        return pipe;
    }
    throw Error("Could not connect to " + name);
}
async function endpoint(name, i, tcp, serverPort, route) {
    const pipe = await player(name,i);
    const wire = net.connect(tcp,"127.0.0.1");
    jobs.push(() => wire.destroy());
    await once(wire,"connect");
    const send = frame => wire.write(JSON.stringify(frame) + "\r\n");
    send({Hello:{username:name,room:{name:"Casting"},version:"1.7.5"}});
    const interval = setInterval(() => send({State:{ping:{clientLatencyCalculation:Date.now()/1000}}}),3000);
    jobs.push(() => clearInterval(interval));
    const env = {...process.env, WEBVIEW2_USER_DATA_FOLDER:path.join(dir,"profile-"+name),
        WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: "--force-renderer-accessibility --mute-audio --autoplay-policy=no-user-gesture-required"};
    delete env.SOROTTE_CAST_MPV_PIPE;
    if (i) env.SOROTTE_CAST_WATCH = "1";
    if (!baseline) env.SOROTTE_CAST_MPV_PIPE = pipe;
    const panel = launch(path.join(helper,"SorotteCast.exe"),[],env);
    roots[panel.pid] = name + ".helper";
    let role, current, version;
    const tell = message => panel.stdin.write(JSON.stringify(message)+"\n");
    const cast = message => send({Set:{sorotteCastV2:message}});
    createInterface({input:wire}).on("line", line => {
        const r = JSON.parse(line).Set?.sorotteCastV2;
        if (!r) return;
        if (r.error) log(name, r.error);
        if (route && r.answer) r.answer = r.answer.replace(/^a=candidate:.* tcp .*\r\n/gim, "").replace(/^(a=candidate:\S+ \d+ udp \d+ 127\.0\.0\.1 )(\d+) /gim,
            (_,prefix,original) => prefix + (+original === serverPort ? route.port : original) + " ");
        role = r.role;
        tell(r);
    });
    createInterface({input:panel.stdout}).on("line", line => {
        const r = JSON.parse(line);
        if (!r.probe) return cast(r);
        version = r.probe.browser;
        current?.(r.probe);
    });
    return { pid:panel.pid, active:() => role === (i ? "viewer" : "presenter"),
        context:() => ({browser:() => ({version:() => version})}),
        evaluate:() => new Promise((resolve,reject) => {
            const timeout = setTimeout(() => reject(Error("No telemetry from "+name)), 5000);
            current = r => { clearTimeout(timeout); current = null; resolve(r); };
            tell({stress:"sample"});
        }) };
}
async function run() {
    prep();
    log(dir);
    const reserve = await socket(), port = reserve.address().port;
    reserve.close();
    const {tcp, url} = await start(fit ? 0 : port);
    if (feed) {
        // Supply a paced 60 fps stream independently of the Windows picker,
        // display refresh and Desktop Window Manager sampling cadence.
        const {join, synthetic} = require("../web-casting.cjs");
        const sender = await join(url, "Web");
        await sender.evaluate(synthetic);
        await sender.evaluate(() => {
            window.patternWidth = 1920;
            window.patternHeight = 1080;
            window.patternFps = 60;
        });
        await sender.getByLabel("Resolution").selectOption("1080");
        await sender.getByLabel("Frame rate").selectOption("60");
        await sender.getByRole("button", {name:"Choose window", exact:true}).click();
        await sender.locator("#castSurface[data-live=yes]").waitFor();
        const viewer = await endpoint("V",1,tcp,port);
        for (let n = 0; n < 40; n++) {
            await sleep(500);
            if (viewer.active() && (await viewer.evaluate()).drawHeight === 1080) break;
        }
        if (!viewer.active()) throw Error("Desktop viewer did not join the live cast");
        const a = await viewer.evaluate();
        if (a.state !== "connected" || a.drawHeight !== 1080)
            throw Error("Expected a connected 1080p viewer, got " + a.state + " at " + a.drawHeight + "p");
        const since = performance.now();
        await sleep(8000);
        const b = await viewer.evaluate();
        const seconds = (performance.now() - since) / 1000;
        const decoded = (b.frames - a.frames) / seconds;
        const drawn = (b.submitted - a.submitted) / seconds;
        const latencies = b.draws.map(d => d[0]).sort((x,y) => x - y);
        log("Web to mpv", {decoded, drawn, skipped:b.busy - a.busy, height:b.drawHeight,
            medianMs:latencies[Math.floor(latencies.length / 2)], p95Ms:latencies[Math.floor(latencies.length * 0.95)]});
        if (b.drawHeight !== 1080 || !(decoded > 50 && drawn > 50) || !(b.samples > a.samples))
            throw Error("Expected 1080p high-frame-rate playback with audio on a capable host");
        await sender.click("#castStop");
        return;
    }
    const title = "SorotteStress"+id;
    const source = launch(mpv,["--no-config","--no-resume-playback","--load-scripts=no","--no-ytdl",
        "--no-terminal","--no-border",fit ? "--geometry=1920x1080+0+0" : "--geometry=1280x720+0+0","--title="+title,"--length=180",
        "--audio-file=av://lavfi:aevalsrc=0.0018*sin(2*PI*750*t)|0.0018*sin(2*PI*1500*t):s=48000",
        fit ? "av://lavfi:testsrc2=size=1920x1080:rate=60" : "av://lavfi:testsrc2=size=1280x720:rate=30"]);
    roots[source.pid] = "pattern";
    const presenter = await endpoint("P",0,tcp,port);
    const picker = launch("pwsh",["-NoProfile","-File",path.join(__dirname,"pick.ps1"),presenter.pid,title]);
    if ((await once(picker,"exit"))[0]) throw Error("Could not select generated window");
    for (let i=0; i<50 && !presenter.active(); i++) await sleep(200);
    if (!presenter.active()) throw Error("Presenter failed to start");
    if (fit) {
        const viewer = await endpoint("V",1,tcp,port);
        const check = step => Promise.all(players.map(player => player(step)));
        let ready = false;
        for (let i = 0; i < 48; i++) {
            await sleep(500);
            if (!viewer.active()) continue;
            const v = await viewer.evaluate();
            if (v.decoded === 1080 && v.drawHeight === 1080 && v.time > 1) { ready = true; break; }
        }
        if (!ready) throw Error("Expected a 1080p viewer");
        await check("live");
        const read = () => Promise.all([presenter.evaluate(), viewer.evaluate()]);
        const before = await read();
        const since = performance.now();
        await sleep(8000);
        const after = await read();
        const seconds = (performance.now() - since) / 1000;
        for (const [i, end] of after.entries()) {
            const begin = before[i];
            const source = v => i ? v.frames : v.encoders["0"].frames;
            const drawTimes = end.draws.map(d => d[0]).sort((a,b) => a - b);
            const fps = (end.submitted - begin.submitted) / seconds;
            log(i ? "Viewer" : "Presenter", {
                ...(!i && {captureFps: ((end.capture - begin.capture) / seconds).toFixed(1)}),
                mediaFps: ((source(end) - source(begin)) / seconds).toFixed(1),
                overlayFps: fps.toFixed(1), skipped: end.busy - begin.busy,
                medianMs: drawTimes[Math.floor(drawTimes.length / 2)],
                p95Ms: drawTimes[Math.floor(drawTimes.length * 0.95)]
            });
            if (end.drawHeight !== 1080 || !(fps > 30)) throw Error("Expected moving HD video above 30 fps");
        }
        await check("key");
        await sleep(3000);
        await check("stats");
        await check("key");
        await sleep(800);
        await check("off");
        source.kill();
        await sleep(4000);
        await check("after");
        const verify = launch("pwsh",["-NoProfile","-File",path.join(__dirname,"verify-fit.ps1"),dir]);
        if ((await once(verify,"exit"))[0]) throw Error("mpv fit checks failed");
        log("Both 1080p overlays filled the old gutters and restored the paused players");
        return;
    }
    const routes = [];
    for (let i=0;i<6;i++) routes.push(await link(port,500+i));
    const viewers = await Promise.all(routes.map((route,i) => endpoint("ABCDEF"[i],i+1,tcp,port,route)));
    const manifest = path.join(dir,"roots.json");
    fs.writeFileSync(manifest,JSON.stringify(roots));
    const monitor = launch("pwsh",["-NoProfile","-File",path.join(__dirname,"monitor.ps1"),manifest]);
    const counters = path.join(dir,"resources.jsonl");
    monitor.stdout.on("data",chunk => fs.appendFileSync(counters,chunk));
    let ok = false;
    for (let i=0; i<65; i++) {
        await sleep(500);
        if (!viewers.every(v => v.active())) continue;
        const stats = await Promise.all(viewers.map(v => v.evaluate()));
        if (i%4 === 0) log("warmup",stats.map(v => [v.height,v.decoded,v.drawHeight,v.time,v.samples,v.paused]));
        if (stats.every(v => v.decoded===720 && v.time>1 && (baseline || v.drawHeight===720))) {
            ok = true;
            break;
        }
    }
    if (!ok) throw Error("Warmup failed: " + viewers.map(v=>v.active()));
    await sleep(3000);
    await Promise.all(players.map(check => check()));
    if (!fs.existsSync(counters)) throw Error("Missing resource counters");
    await presenter.evaluate();
    const report = await measure(viewers,path.join(dir,"report.json"),presenter);
    verify(report);
    await Promise.all(players.map(check => check()));
    log("All seven paused playheads preserved");
}
run().catch(e => { console.error(e); process.exitCode=1; }).finally(async () => {
    for (const stop of jobs.reverse()) stop();
    await finish();
});
