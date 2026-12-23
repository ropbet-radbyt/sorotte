// A WebAssembly instance belongs to one tab. Only data goes through this
// interface. File handles, media URLs and Plex tokens stay in the JS adapters.
let wasm;
const encoder = new TextEncoder(), decoder = new TextDecoder();

// Share one load across concurrent users of a media library. A failed
// request should only affect this attempt, not later files in the tab.
export function mediaScript(src, initialize) {
    let pending;
    return () => pending ??= new Promise((resolve, reject) => {
        const script = document.createElement("script");
        script.src = src;
        script.onload = resolve;
        script.onerror = error => {
            script.remove();
            reject(error);
        };
        document.head.append(script);
    }).then(initialize).catch(error => {
        pending = null;
        throw error;
    });
}

export async function loadCore(bytes) {
    if (wasm) return wasm;
    const imports = { sorotte: {
        unix_seconds: () => Date.now() / 1000,
        random_word: () => crypto.getRandomValues(new Uint32Array(1))[0],
    } };
    const { instance } = await (bytes ? WebAssembly.instantiate(bytes, imports) :
        WebAssembly.instantiateStreaming(fetch("/player.wasm"), imports));
    return wasm = instance.exports;
}

export function call(op, data = {}) {
    const bytes = encoder.encode(JSON.stringify({ op, ...data }));
    const ptr = wasm.request_buffer(bytes.length);
    if (!ptr) throw Error("Client request too large");
    new Uint8Array(wasm.memory.buffer, ptr, bytes.length).set(bytes);
    const length = wasm.process_request();
    if (!length) throw Error("Invalid client request");
    const result = wasm.response_buffer();
    return JSON.parse(decoder.decode(new Uint8Array(wasm.memory.buffer, result, length)));
}
