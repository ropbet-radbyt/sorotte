// Mirrors the filename and mediaSize lookups in sorotte-plex. Only the
// viewer's chosen server receives a basename or a byte count.
const fold = value => value.normalize("NFC").toLowerCase();
const positive = value => Number.isSafeInteger(Number(value)) && Number(value) > 0 ? Number(value) : 0;
const basename = path => String(path || "").split(/[\\/]/).pop().split("?")[0];

export function roomVideo(item, peers) {
    const ref = /^plex:\/\/([a-zA-Z0-9_-]+)\/metadata\/(\d{1,20})(?:\?(.*))?$/i.exec(item?.plex || "");
    const hints = new URLSearchParams(ref?.[3]);
    const files = peers.filter(f => typeof f?.name === "string" && !f.name.includes("://"));
    // Older clients only announce Set.file. Without a playlist there must
    // be one unambiguous peer filename before we can offer to match it.
    const names = new Set(files.map(f => basename(f.name)).filter(Boolean));
    const filename = basename(hints.get("file"));
    const name = filename || item?.name || (names.size === 1 && [...names][0]);
    if (!name || (!ref && item?.file?.includes("://"))) return null;
    const same = files.filter(f => fold(basename(f.name)) === fold(name));
    const sizes = new Set(same.map(f => positive(f.size)).filter(Boolean));
    const durations = same.map(f => positive(Math.round(Number(f.duration) * 1000))).filter(Boolean);
    const size = positive(hints.get("size")), duration = positive(hints.get("duration"));
    if (size) sizes.add(size);
    if (duration) durations.unshift(duration);
    return {
        name, key: item?.key ?? name, legacy: !item,
        plex: item?.plex, reference: ref && { machine: ref[1], key: ref[2], filename },
        size: sizes.size === 1 ? [...sizes][0] : 0, duration: durations[0] || 0,
        conflict: sizes.size > 1 || durations.some(ms => Math.abs(ms - durations[0]) > 1000),
    };
}

export function playableParts(item) {
    const parts = [];
    for (const media of item?.Media || []) {
        if (media.Part?.length !== 1) continue;
        const part = media.Part[0];
        if (!/^\/library\/parts\/\d+\/[^?#\\]+$/.test(part.key)) continue;
        parts.push({
            path: part.key, name: basename(part.file), size: positive(part.size),
            duration: positive(part.duration) || positive(media.duration) || positive(item.duration),
            key: String(item.ratingKey), title: [item.grandparentTitle, item.parentTitle, item.title].filter(Boolean).join(" · "),
        });
    }
    return parts;
}

function compatible(target, part) {
    return (!target.size || !part.size || target.size === part.size) &&
        (!target.duration || !part.duration || Math.abs(target.duration - part.duration) <= 1000);
}

export async function findCopy(target, get, machine) {
    // A rating key is only meaningful on the server that issued it. Even
    // there a single movie can have several different files.
    if (target.reference && target.reference.machine === machine) {
        const { key, filename } = target.reference;
        const data = await get("/library/metadata/" + key);
        const candidates = playableParts(data.Metadata?.[0]).map(part => ({ ...part, key }));
        const versions = candidates.filter(part => compatible(target, part) &&
            (!filename || fold(part.name) === fold(filename)));
        if (versions.length === 1 && !target.conflict) return { match: versions[0] };
        return { candidates, complete: true };
    }
    const sections = (await get("/library/sections")).Directory || [];
    const filters = [];
    for (const section of sections) {
        if (!/^\d+$/.test(section.key) || ["artist", "photo"].includes(section.type)) continue;
        for (const type of section.type === "movie" ? [1] : section.type === "show" ? [4] : [1, 4]) {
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
    const versions = named.candidates.filter(part => compatible(target, part));
    if (named.complete && versions.length === 1 && !target.conflict) return { match: versions[0] };
    if (!versions.length && canUseSize) {
        const sized = await lookup("mediaSize", target.size);
        const [part] = sized.candidates;
        if (sized.complete && sized.candidates.length === 1 && part.duration &&
            Math.abs(target.duration - part.duration) <= 1000) return { match: part };
        if (sized.candidates.length) return sized;
    }
    return named;
}
