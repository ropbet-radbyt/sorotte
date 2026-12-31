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
const baseline = process.argv.includes("--baseline");
const id = Date.now();
const dir = path.resolve("target", "mpv-stress-" + (baseline ? "webview-" : "attached-") + id);
const helper = path.join(dir, "helper");
const mpv = process.env.SOROTTE_MPV_SMOKE_BIN || "C:/Program Files/mpv/mpv.exe";
const jobs = [], roots = {}, players = [], tickets = new Set();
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
        .replace("if (waiting) continue;", "if (waiting) { stressBusy++; continue; }")
        .replace("await frame.copyTo", "stressSubmitted = performance.now(); stressBytes += width*height*4; stressHeight = height; await frame.copyTo");
    if (!js.includes("stressSubmitted")) throw Error("Update instrumentation for host.js");
    fs.writeFileSync(host, sample.toString() + "\n" + instrument + "\n" + js);
}
async function player(name, i) {
    const pipe = "\\\\.\\pipe\\SorotteStress" + id + name;
    const pos = i === 0 ? [1280,0] : [((i-1)%3)*640,720+Math.floor((i-1)/3)*360];
    const child = launch(mpv, ["--no-config","--no-terminal","--no-resume-playback","--load-scripts=no",
        "--no-border","--idle=yes","--force-window=yes","--pause","--mute=no","--no-audio",
        "--geometry=640x360+" + pos.join("+"),"--input-ipc-server=" + pipe,
        "av://lavfi:color=c=black:size=640x360:rate=30"]);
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
        players.push(async () => {
            // This is a dedicated test player. Only its generated pattern is sampled.
            if (!(await cmd("get_property","pause")) || await cmd("get_property","time-pos") !== 0)
                throw Error("Paused clip moved in " + name);
            const shot = path.join(dir,name+".png");
            await cmd("screenshot-to-file",shot,"window");
            if (!baseline && fs.statSync(shot).size < 10000) throw Error("Blank mpv " + name);
        });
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
        WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: "--force-renderer-accessibility --mute-audio"};
    delete env.SOROTTE_CAST_MPV_PIPE;
    if (!baseline) env.SOROTTE_CAST_MPV_PIPE = pipe;
    const panel = launch(path.join(helper,"SorotteCast.exe"),[],env);
    roots[panel.pid] = name + ".helper";
    let role, current, version;
    const tell = message => panel.stdin.write(JSON.stringify(message)+"\n");
    const cast = message => send({Set:{sorotteCastV1:message}});
    createInterface({input:wire}).on("line", line => {
        const r = JSON.parse(line).Set?.sorotteCastV1;
        if (!r) return;
        if (r.error) log(name, r.error);
        if (route && r.answer) r.answer = r.answer.replace(/^(a=candidate:\S+ \d+ udp \d+ 127\.0\.0\.1 )(\d+) /gim,
            (_,prefix,original) => prefix + (+original === serverPort ? route.port : original) + " ");
        role = r.role;
        tell(r);
        for (const v of r.viewers || []) {
            if (!v.approved && /^[A-F]$/.test(v.name) && !tickets.has(v.ticket)) {
                tickets.add(v.ticket);
                cast({op:"decide",id:r.id,ticket:v.ticket,allow:true});
            }
        }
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
    const {tcp} = await start(port);
    const title = "SorotteStress"+id;
    const source = launch(mpv,["--no-config","--no-resume-playback","--load-scripts=no","--no-ytdl",
        "--no-terminal","--no-border","--geometry=1280x720+0+0","--title="+title,"--length=180",
        "--audio-file=av://lavfi:aevalsrc=0.0018*sin(2*PI*750*t)|0.0018*sin(2*PI*1500*t):s=48000",
        "av://lavfi:testsrc2=size=1280x720:rate=30"]);
    roots[source.pid] = "pattern";
    const presenter = await endpoint("P",0,tcp,port);
    const picker = launch("pwsh",["-NoProfile","-File",path.join(__dirname,"pick.ps1"),presenter.pid,title]);
    if ((await once(picker,"exit"))[0]) throw Error("Could not select generated window");
    for (let i=0; i<50 && !presenter.active(); i++) await sleep(200);
    if (!presenter.active()) throw Error("Presenter failed to start");
    const routes = [];
    for (let i=0;i<6;i++) routes.push(await link(port,500+i));
    const viewers = await Promise.all(routes.map((route,i) => endpoint("ABCDEF"[i],i+1,tcp,port,route)));
    const manifest = path.join(dir,"roots.json");
    fs.writeFileSync(manifest,JSON.stringify(roots));
    const monitor = launch("pwsh",["-NoProfile","-File",path.join(__dirname,"monitor.ps1"),manifest]);
    const counters = path.join(dir,"resources.jsonl");
    monitor.stdout.on("data",chunk => fs.appendFileSync(counters,chunk));
    await Promise.all(viewers.map(async v => {
        const ask = launch("pwsh",["-NoProfile","-File",path.join(__dirname,"pick.ps1"),v.pid,"viewer"]);
        if ((await once(ask,"exit"))[0]) throw Error("Viewer could not request access");
    }));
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
