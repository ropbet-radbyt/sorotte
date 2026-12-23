const net = require("node:net");
const { once } = require("node:events");
const { createInterface } = require("node:readline");

async function connectMpv(endpoint, until) {
    let ipc;
    await until("mpv IPC", async () => {
        ipc = net.createConnection(endpoint);
        try { await once(ipc, "connect"); return true; } catch { return false; }
    });
    const lines = createInterface({ input: ipc });
    lines.on("error", () => {});
    let sequence = 0;
    const command = (...command) => new Promise((resolve, reject) => {
        const id = ++sequence;
        const timer = setTimeout(() => {
            lines.off("line", handle);
            reject(Error("No mpv reply"));
        }, 3000);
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
    return { ipc, command };
}

module.exports = { connectMpv };
