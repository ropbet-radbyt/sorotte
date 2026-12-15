import assert from "node:assert/strict";
import test from "node:test";
import { findCopy, roomVideo } from "../crates/sorotte-web/static/plex-match.js";
import { indexFile, localMatch } from "../crates/sorotte-web/static/folders.js";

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

const uri = "plex://home/metadata/42?file=Season%201%2FEpisode.mkv&size=1200321&duration=123250";
const selection = roomVideo({ name: "Episode title", key: uri, plex: uri }, []);

test("a Plex row resolves a local file from its filename hint, before opening any unrelated handles", async () => {
    const root = { name: "Shows", index: new Map() };
    let reads = 0;
    indexFile(root.index, { name: "Private.mkv", getFile() { reads++; } });
    indexFile(root.index, { name: file.name, getFile() { reads++; return file; } });
    indexFile(root.index, { name: file.name, size: 123 });
    assert.equal(selection.name, file.name);
    assert.equal(selection.size, file.size);
    assert.equal(selection.duration, 123250);
    assert.equal((await localMatch(selection, [root])).copy.file, file);
    assert.equal(reads, 1);
    const conflicting = roomVideo({ key: uri, plex: uri }, [{ ...file, size: 42 }]);
    assert.equal((await localMatch(conflicting, [root])).copy, undefined);
});

test("prefer exact case, reject stale hits and never choose between equal local copies by scan order", async () => {
    const root = { name: "Local", index: new Map() };
    const other = { name: "Also local", index: new Map() };
    const folded = { ...file, name: "EPISODE.MKV" };
    indexFile(root.index, folded);
    indexFile(root.index, { name: file.name, getFile() { throw Error("Moved"); } });
    assert.equal((await localMatch(selection, [root])).copy.file, folded);
    indexFile(other.index, file);
    assert.equal((await localMatch(selection, [root, other])).copy.file, file);
    indexFile(root.index, file);
    assert.deepEqual(await localMatch(selection, [root, other]), { ambiguous: true });
    indexFile(root.index, { name: "private.txt", size: 20 });
    assert(!root.index.has("private.txt"));
});

test("Plex metadata keys are server-specific and the matching version can be last", async () => {
    const wrong = part(42, "Another version.mkv"), right = part(42, file.name);
    const direct = async route => {
        assert.equal(route, "/library/metadata/42");
        return { Metadata: [{ Media: [...wrong.Media, ...right.Media] }] };
    };
    assert.equal((await findCopy(selection, direct, "home")).match.name, file.name);
    const onOtherServer = await findCopy(selection, results([part(56, file.name)]), "remote");
    assert.equal(onOtherServer.match.key, "56");
    const tie = await findCopy(selection, async () => ({
        Metadata: [{ Media: [...right.Media, ...part(44, file.name).Media] }],
    }), "home");
    assert(!tie.match);
    assert.equal(tie.candidates.length, 2);
});
