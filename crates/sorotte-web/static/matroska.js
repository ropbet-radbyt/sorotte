// Read only the Matroska metadata needed for selectable text subtitles.
// Cluster bytes are fetched on demand near playback, never during a scan.
function vint(bytes, at, id = false) {
    const length = Math.clz32(bytes[at]) - 23;
    if (length > 8 || at + length > bytes.length) throw Error("Invalid Matroska integer");
    let value = bytes[at] & (id ? 255 : 255 >> length);
    for (let i = 1; i < length; i++) value = value * 256 + bytes[at + i];
    return { value, next: at + length };
}
function header(bytes, at) {
    const id = vint(bytes, at, true);
    const size = vint(bytes, id.next);
    return { id: id.value, start: size.next, end: size.next + size.value };
}
function* children(bytes) {
    for (let i = 0; i < bytes.length;) {
        const { id, start, end } = header(bytes, i);
        if (end > bytes.length) break;
        yield [id, bytes.subarray(start, end)];
        i = end;
    }
}
const number = bytes => bytes?.reduce((n, b) => n * 256 + b, 0);
const decoder = new TextDecoder();
const string = bytes => decoder.decode(bytes).replace(/\0+$/, "");

function reader(copy, signal) {
    const size = copy.file?.size || copy.size;
    return async (start, end) => {
        signal.throwIfAborted();
        end = Math.min(size, end);
        if (!Number.isSafeInteger(start) || start < 0 || !Number.isSafeInteger(end) ||
            end <= start || end - start > 32 * 1024 * 1024) throw Error("Unsupported subtitle range");
        if (copy.file) return new Uint8Array(await copy.file.slice(start, end).arrayBuffer());
        const response = await fetch(copy.url, { signal, credentials: "omit", redirect: "error",
            headers: { Range: "bytes=" + start + "-" + (end - 1) } });
        if (response.status !== 206 || Number(response.headers.get("content-length")) !== end - start) {
            await response.body?.cancel();
            throw Error("Range request unavailable");
        }
        return new Uint8Array(await response.arrayBuffer());
    };
}

function* subtitles(cluster, track, scale) {
    let base = 0;
    for (const [id, body] of children(cluster)) {
        if (id === 0xe7) base = number(body);
        if (id !== 0xa0 && !(track.pgs && id === 0xa3)) continue;
        const group = id === 0xa0 ? new Map(children(body)) : null;
        const block = group ? group.get(0xa1) : body, duration = number(group?.get(0x9b));
        if (!block || (!duration && !track.pgs)) continue;
        const { value, next } = vint(block, 0);
        if (value !== track.id || block.length <= next + 3 || block.length > (track.pgs ? 1048576 : 65536)) continue;
        const offset = new DataView(block.buffer, block.byteOffset).getInt16(next);
        const start = (base + offset) * scale;
        if (track.pgs) {
            yield { start, packet: block.slice(next + 3) };
            continue;
        }
        let text = string(block.subarray(next + 3));
        const fields = track.assHeader ? text.split(",") : null;
        if (track.ass) text = text.split(",").slice(8).join(",");
        yield { start, end: start + duration * scale, text, fields };
    }
}

export async function matroska(copy, signal) {
    const read = reader(copy, signal);
    const head = await read(0, 131072);
    const ebml = header(head, 0);
    if (ebml.id !== 0x1a45dfa3) return [];
    const segment = header(head, ebml.end);
    if (segment.id !== 0x18538067) return [];
    const base = segment.start;
    const index = new Map();
    const top = new Map();
    for (const [id, bytes] of children(head.subarray(base))) {
        top.set(id, bytes);
        if (id !== 0x114d9b74) continue;
        for (const [entry, value] of children(bytes)) {
            if (entry !== 0x4dbb) continue;
            const seek = new Map(children(value));
            index.set(number(seek.get(0x53ab)), base + number(seek.get(0x53ac)));
        }
    }
    async function element(at, id) {
        const prefix = await read(at, at + 16);
        const item = header(prefix, 0);
        if (item.id !== id) throw Error("Unsupported Matroska index");
        return read(at + item.start, at + item.end);
    }
    const find = id => top.get(id) || element(index.get(id), id);
    const info = new Map(children(await find(0x1549a966)));
    const scale = (number(info.get(0x2ad7b1)) || 1000000) / 1e9;
    let fontData;
    async function attachments() {
        const fonts = [];
        if (!index.has(0x1941a469) && !top.has(0x1941a469)) return fonts;
        for (const [id, file] of children(await find(0x1941a469))) {
            if (id !== 0x61a7) continue;
            const fields = new Map(children(file)), data = fields.get(0x465c);
            if (data && /\.(otf|ttf|woff2?)$/i.test(string(fields.get(0x466e)))) fonts.push(data);
            if (fonts.length >= 48) break;
        }
        return fonts;
    }
    const fonts = () => fontData ??= attachments().catch(() => []);
    const tracks = [];
    for (const [id, data] of children(await find(0x1654ae6b))) {
        if (id !== 0xae) continue;
        const fields = new Map(children(data));
        const codec = string(fields.get(0x86));
        const pgs = codec === "S_HDMV/PGS";
        if ((!pgs && !["S_TEXT/ASS", "S_TEXT/SSA", "S_TEXT/UTF8"].includes(codec)) || fields.has(0x6d80)) continue;
        const language = string(fields.get(0x22b59c));
        const label = [language, string(fields.get(0x536e)), codec.slice(7)].filter(Boolean).join(" · ");
        const ass = !pgs && codec !== "S_TEXT/UTF8";
        const assHeader = ass && fields.has(0x63a2) ? string(fields.get(0x63a2)) : null;
        tracks.push({ label, language, pgs, ass, assHeader, fonts, id: number(fields.get(0xd7)), load });
    }
    let clusters;
    async function load(video, track, add, active) {
        if (!clusters) {
            const points = new Map();
            for (const [id, bytes] of children(await find(0x1c53bb6b))) {
                if (id !== 0xbb) continue;
                const cue = [...children(bytes)];
                const time = number(cue.find(([id]) => id === 0xb3)?.[1]) * scale;
                if (!Number.isFinite(time)) continue;
                // A cue point may list multiple tracks. Keep the first indexed
                // time and the last known cue end even when they share a cluster.
                for (const [kind, data] of cue) {
                    if (kind !== 0xb7) continue;
                    const location = new Map(children(data));
                    const at = base + number(location.get(0xf1));
                    if (!Number.isSafeInteger(at)) continue;
                    const point = points.get(at) ?? { at, time, end: time };
                    point.time = Math.min(point.time, time);
                    point.end = Math.max(point.end, time + (number(location.get(0xb2)) || 0) * scale);
                    points.set(at, point);
                }
            }
            clusters = [...points.values()].sort((a, b) => a.time - b.time);
            if (!clusters.length) throw Error("No cluster index");
        }
        const seen = new Set();
        while (active()) {
            const now = video.currentTime;
            if (track.pgs) {
                clusters.forEach(({ at, time, end }, i) => {
                    if (time > now + 50 || Math.max(end, clusters[i + 1]?.time ?? Infinity) < now - 50) seen.delete(at);
                });
            }
            const next = clusters.find(({ at, time, end }, i) => !seen.has(at) && time < now + 12 &&
                Math.max(end, clusters[i + 1]?.time ?? Infinity) >= now - 10);
            if (!next) {
                await new Promise(resolve => setTimeout(resolve, 500));
                continue;
            }
            const { at } = next;
            const cluster = await element(at, 0x1f43b675);
            if (!active()) return;
            for (const cue of subtitles(cluster, track, scale)) add(cue);
            seen.add(at);
        }
    }
    return tracks;
}
