// A WebAssembly instance belongs to one tab. Only data goes through this
// interface. File handles, media URLs and Plex tokens stay in the JS adapters.
let wasm;
const encoder = new TextEncoder(), decoder = new TextDecoder();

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
