import { call } from "./core.js";
const fold = value => value.normalize("NFC").toLowerCase();
const positive = value => Number.isSafeInteger(Number(value)) && Number(value) > 0 ? Number(value) : 0;
const basename = path => String(path || "").split(/[\\/]/).pop().split("?")[0];

export function roomVideo(item, peers) {
    const files = peers.filter(p => typeof p?.name === "string").map(p => ({
        name: p.name, size: positive(p.size), duration: Number(p.duration) || 0,
    }));
    return call("target", { item, peers: files });
}

export function playableParts(item) {
    const parts = [];
    for (const media of item?.Media || []) {
        if (media.Part?.length !== 1) continue;
        const part = media.Part[0];
        const match = /^\/library\/parts\/(\d+)\/[^?#\\]+$/.exec(part.key);
        if (!match) continue;
        parts.push({
            id: match[1], kind: item.type, path: part.key, name: basename(part.file), size: positive(part.size),
            duration: positive(part.duration) || positive(media.duration) || positive(item.duration),
            key: String(item.ratingKey), title: [item.grandparentTitle, item.parentTitle, item.title].filter(Boolean).join(" · "),
        });
    }
    return parts;
}

function select(target, candidates, mode) {
    const parts = candidates.map(({ id, kind, name, size, duration, key }) => ({ id, kind, name, size, duration, key }));
    const { index, trySize } = call("parts", { target, parts, mode });
    return { match: index == null ? null : candidates[index], trySize };
}

export async function findCopy(target, get, machine) {
    // A rating key is only meaningful on the server that issued it. Even
    // there a single movie can have several different files.
    if (target.reference && target.reference.machine === machine) {
        const { key } = target.reference;
        const data = await get("/library/metadata/" + key);
        const candidates = playableParts(data.Metadata?.[0]).map(part => ({ ...part, key }));
        const { match } = select(target, candidates, "item");
        if (match) return { match };
        return { candidates, complete: true };
    }
    const sections = (await get("/library/sections")).Directory || [];
    const filters = [];
    const types = call("sections", { types: sections.map(section => section.type || "") });
    for (const [i, section] of sections.entries()) {
        if (!/^\d+$/.test(section.key)) continue;
        for (const type of types[i]) {
            filters.push({ section: section.key, type });
        }
    }

    async function lookup(field, value) {
        const parts = new Map();
        let complete = filters.length <= 32;
        // Some servers ignore a filter. Never treat a partial page as proof
        // of uniqueness or download an entire library to resolve one item.
        for (let i = 0; i < Math.min(32, filters.length); i += 4) {
            await Promise.all(filters.slice(i, i + 4).map(async ({ section, type }) => {
                const args = new URLSearchParams({ type, [field]: value, includeGuids: "1",
                    "X-Plex-Container-Start": "0", "X-Plex-Container-Size": "16" });
                const data = await get("/library/sections/" + section + "/all?" + args);
                const rows = data.Metadata || [];
                if (Number(data.totalSize ?? data.size) !== rows.length || rows.length > 16 ||
                    (data.totalSize == null && rows.length === 16)) complete = false;
                for (const row of rows.slice(0, 16)) {
                    if (!/^\d{1,20}$/.test(row.ratingKey) || !["movie", "episode"].includes(row.type)) continue;
                    for (const part of playableParts(row)) {
                        const matches = field === "file" ? fold(part.name) === fold(value) : part.size === value;
                        if (matches) parts.set(part.path, part);
                    }
                }
            }));
        }
        return { candidates: [...parts.values()], complete };
    }

    // A server may support only one of these filters. A failed query never
    // produces a partial automatic match.
    const canUseSize = target.size && target.duration && !target.conflict;
    let named;
    try {
        named = await lookup("file", target.name);
    } catch (error) {
        if (!canUseSize || error.name === "AbortError") throw error;
        named = { candidates: [], complete: false };
    }
    const { match, trySize } = named.complete ? select(target, named.candidates, "file") :
        { trySize: !named.candidates.length && canUseSize };
    if (match) return { match };
    if (trySize) {
        const sized = await lookup("mediaSize", target.size);
        const part = sized.complete && select(target, sized.candidates, "mediaSize").match;
        if (part) return { match: part };
        if (sized.candidates.length) return sized;
    }
    return named;
}
