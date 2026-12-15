import assert from "node:assert/strict";
import test from "node:test";
import { findCopy, roomVideo } from "../crates/sorotte-web/static/plex-match.js";

const file = { name: "Episode.mkv", size: 1200321, duration: 123.25 };
const target = roomVideo(null, [file]);
function part(id, filename, ms = 123250, size = file.size) {
    return { type: "episode", ratingKey: id, duration: ms, Media: [{ Part: [
        { key: "/library/parts/" + id + "/file.mkv", file: filename, size },
    ] }] };
}

function results(byName, bySize = [], total) {
    return async path => {
        if (path === "/library/sections") return { Directory: [{ key: "1", type: "show" }] };
        const params = new URL(path, "https://fixture.invalid").searchParams;
        const items = params.has("file") ? byName : bySize;
        return { Metadata: items, size: items.length, totalSize: total ?? items.length };
    };
}

test("a file-only room needs a single filename and a playlist always wins", () => {
    const other = { ...file, name: "Other.mkv" };
    assert.equal(roomVideo(null, [file, other]), null);
    assert.equal(roomVideo(null, [{ name: "https://example.com/movie?token=hidden" }]), null);
    assert.equal(roomVideo({ ...other, key: other.name }, [file]).size, 0);
    assert.equal(target.duration, 123250);
});

test("the matching version can use a Windows path and a different case", async () => {
    const row = part(2, "C:\\private\\EPISODE.MKV");
    const { match } = await findCopy(target, results([row]));
    assert.equal(match.name, "EPISODE.MKV");
});

test("conflicting peer hints and incomplete searches require a choice", async () => {
    const row = part(1, file.name);
    const conflict = roomVideo(null, [file, { ...file, size: file.size - 1 }]);
    assert.equal((await findCopy(conflict, results([row]))).match, undefined);
    assert.equal((await findCopy(target, results([row], [], 72))).match, undefined);
    assert.equal((await findCopy(target, results([part(2, file.name, 123250, 444)]))).match, undefined);
});

test("virtual filenames need a unique size and matching duration", async () => {
    const renamed = part(1, "Renamed.mkv", 124250);
    const different = part(2, "Other.mkv", 124251);
    assert.equal((await findCopy(target, results([], [renamed]))).match.name, "Renamed.mkv");
    assert.equal((await findCopy(target, results([], [different]))).match, undefined);
    assert.equal((await findCopy(target, results([], [renamed, different]))).match, undefined);
    assert.equal((await findCopy(target, results([], [renamed], 52))).match, undefined);
});
