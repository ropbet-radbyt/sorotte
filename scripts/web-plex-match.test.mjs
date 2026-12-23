import { readFile } from "node:fs/promises";
import { loadCore, call } from "../crates/sorotte-web/static/core.js";
import assert from "node:assert/strict";
import test from "node:test";
import { findCopy, roomVideo } from "../crates/sorotte-web/static/plex-match.js";
import { indexFile, localMatch } from "../crates/sorotte-web/static/folders.js";

const core = await loadCore(await readFile(new URL("../target/wasm32-unknown-unknown/release/sorotte_web_player.wasm", import.meta.url)));

const file = { name: "Episode.mkv", size: 1200321, duration: 123.25 };
const target = roomVideo(null, [file]);
function part(id, filename, ms = 123250, size = file.size) {
    return { type: "episode", ratingKey: id, duration: ms, Media: [{ duration: ms, Part: [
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

test("the order of three peers cannot hide a duration conflict from local or Plex matching", async () => {
    const root = { index: new Map(), name: "Local" };
    indexFile(root.index, file);
    const row = part(1, file.name);
    const peers = [file, { ...file, duration: 122.5 }, { ...file, duration: 124 }];
    for (const first of peers) {
        const video = roomVideo(null, [first, ...peers.filter(peer => peer !== first)]);
        assert.equal((await localMatch(video, [root])).copy, undefined);
        assert.equal((await findCopy(video, results([row]))).match, undefined);
        assert.equal(video.conflict, true);
    }
    const close = roomVideo(null, [file, { ...file, duration: 124.25 }]);
    assert.equal((await localMatch(close, [root])).copy.file, file);
});

test("virtual filenames need a unique size and matching duration", async () => {
    const renamed = part(1, "Renamed.mkv", 124250);
    const different = part(2, "Other.mkv", 124251);
    assert.equal((await findCopy(target, results([], [renamed]))).match.name, "Renamed.mkv");
    assert.equal((await findCopy(target, results([], [different]))).match, undefined);
    assert.equal((await findCopy(target, results([], [renamed, different]))).match, undefined);
    assert.equal((await findCopy(target, results([], [renamed], 52))).match, undefined);
    const wrongSize = part(3, file.name, 123250, 444);
    assert.equal((await findCopy(target, results([wrongSize], [renamed]))).match.name, "Renamed.mkv");
    assert.equal((await findCopy(target, results([part(4, file.name), part(5, file.name)], [renamed]))).match, undefined);
});

const uri = "plex://home/metadata/42?file=Season%201%2FEpisode.mkv&size=1200321&duration=123250";
const selection = roomVideo({ name: "Episode title", key: uri, plex: uri }, []);

test("a Plex filename takes precedence over the fallback title in the local index", async () => {
    const key = uri + "&title=Fallback.mkv";
    const video = roomVideo({ key, plex: key }, []);
    const root = { name: "Shows", index: new Map() };
    const fallback = { ...file, name: "Fallback.mkv" };
    indexFile(root.index, fallback);
    assert.equal((await localMatch(video, [root])).copy.file, fallback);
    indexFile(root.index, file, 3);
    assert.equal((await localMatch(video, [root])).copy.file, file);
});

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

test("renamed local Plex candidates require unique size and corroborating duration", async () => {
    const root = { name: "TV", index: new Map() };
    const renamed = { ...file, name: "Original.mkv" };
    indexFile(root.index, renamed);
    const match = (ms, target = selection) => localMatch(target, [root], undefined, async () => ms);
    assert.equal((await match(124250)).copy.file, renamed);
    assert.equal((await match(124251)).copy, undefined);
    assert.match((await match(124251)).message, /duration differs/);
    assert.equal((await match(0)).copy, undefined);
    assert.equal((await match(123250, { ...selection, reference: null })).copy, undefined);
    assert.equal((await match(123250, { ...selection, conflict: true })).copy, undefined);
    indexFile(root.index, { ...file, name: "Second.mkv" });
    assert.equal((await localMatch(selection, [root])).ambiguous, true);
});

test("cancelled and incomplete local scans cannot pick a renamed file", async () => {
    const root = { name: "TV", index: new Map() };
    indexFile(root.index, { ...file, name: "Original.mkv" });
    const locked = { name: "Archive", index: new Map(), needsAccess: true };
    const skipped = await localMatch(selection, [root, locked], undefined, () => 123250);
    assert.equal(skipped.copy, undefined, "a folder awaiting permission can hide another same-size copy");
    root.incomplete = true;
    assert.equal((await localMatch(selection, [root], undefined, () => 123250)).copy, undefined);
    const exact = { name: "Shows", index: new Map(), incomplete: true };
    indexFile(exact.index, file);
    assert.equal((await localMatch(selection, [exact])).copy.file, file);
    root.incomplete = false;
    indexFile(root.index, { name: "Missing.mkv", getFile() { throw Error("Moved"); } });
    const partial = await localMatch(selection, [root], undefined, () => 123250);
    assert.equal(partial.copy, undefined);
    assert.match(partial.message, /Rescan/);
    await assert.rejects(localMatch(selection, [root], AbortSignal.abort()), { name: "AbortError" });
});

test("all peers with equivalent playlist names contribute their file sizes", async () => {
    const movie = { ...file, name: "Été.mkv" };
    const root = { name: "Local", index: new Map() };
    indexFile(root.index, movie);
    const item = { name: movie.name, key: movie.name };
    for (const name of ["ÉTÉ.MKV", "E\u0301te\u0301.mkv"]) {
        const other = { ...movie, name, size: movie.size + 1 };
        const video = roomVideo(item, [movie, other]);
        assert.equal((await localMatch(video, [root])).copy, undefined, name);
        assert.equal(video.conflict, true);
        assert.equal(roomVideo(item, [other]).size, other.size);
    }
});

test("canonically equivalent file announcements agree without a playlist", () => {
    const peers = ["Été.mkv", "E\u0301te\u0301.mkv"].map(name => ({ ...file, name }));
    assert.equal(roomVideo(null, peers)?.size, file.size);
});

test("exact case precedes configured folder order, and equal ranks are ambiguous", async () => {
    const root = { name: "Local", index: new Map() };
    const other = { name: "Also local", index: new Map() };
    const folded = { ...file, name: "EPISODE.MKV" };
    indexFile(root.index, folded);
    indexFile(root.index, { name: file.name, getFile() { throw Error("Moved"); } });
    assert.equal((await localMatch(selection, [root])).copy.file, folded);
    indexFile(other.index, file);
    assert.equal((await localMatch(selection, [root, other])).copy.file, file);
    indexFile(root.index, file);
    assert.equal((await localMatch(selection, [root, other])).copy.folder, "Local");
    indexFile(root.index, file);
    assert.deepEqual(await localMatch(selection, [root, other]), { ambiguous: true });
    indexFile(root.index, { name: "private.txt", size: 20 });
    assert(!root.index.has("private.txt"));
});

test("a folder finds an NFC filename on a decomposed filesystem", async () => {
    const root = { name: "Shared", index: new Map() };
    const stored = { ...file, name: "Cafe\u0301.mkv" };
    indexFile(root.index, stored);
    const video = roomVideo(null, [{ ...file, name: "Café.mkv" }]);
    const { copy } = await localMatch(video, [root]);
    assert.equal(copy?.file, stored);
    assert.equal(copy.name, stored.name, "keep the actual filename for opening the selected copy");
});

test("Unicode case matching keeps exact spelling ahead of folder order", async () => {
    const root = { name: "Local", index: new Map() };
    const other = { name: "Other", index: new Map() };
    const stored = { ...file, name: "ÉTÉ.mkv" };
    const exact = { ...file, name: "été.mkv" };
    const video = roomVideo(null, [exact]);
    indexFile(root.index, stored);
    assert.equal((await localMatch(video, [root])).copy?.file, stored);
    indexFile(other.index, exact);
    assert.equal((await localMatch(video, [root, other])).copy?.file, exact);
    indexFile(root.index, { ...stored, name: "ÉtÉ.mkv" });
    assert.equal((await localMatch(video, [root])).ambiguous, true);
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

test("desktop Plex part ranking prefers exact case and uses duration to break a remaining tie", async () => {
    const first = part(1, "EPISODE.MKV", 123250);
    const second = part(2, file.name, 123800);
    const third = part(3, file.name, 123300);
    const get = async () => ({ Metadata: [{ type: "episode", Media: [
        ...first.Media, ...second.Media, ...third.Media,
    ] }] });
    const { match } = await findCopy(selection, get, "home");
    assert.equal(match.path, "/library/parts/3/file.mkv");
});

test("an unfinished local scan blocks streaming and a resolved local copy wins", () => {
    const source = (scanning, local, plex) => call("source", { scanning, local, plex });
    assert.equal(source(true, false, true), "wait");
    assert.equal(source(false, true, true), "local");
    assert.equal(source(false, false, true), "plex");
    assert.equal(source(false, false, false), "missing");
});

const receive = (message, now = 1) => call("receive", { line: JSON.stringify(message), now })[0];
const hello = { username: "Viewer", room: { name: "Movies" }, version: "1.7.5",
    features: { sharedPlaylists: true, sorottePlexPlaylistUris: true,
        readiness: true, chat: true } };

test("only a replacement socket for the same viewer in the same room returns the readiness token", () => {
    const key = "sorotteReadinessReconnectToken";
    for (const [name, room, reconnect, expected] of [
        ["Viewer", "Movies", true, "opaque"],
        ["Viewer", "Other", true, undefined],
        ["Other", "Movies", true, undefined],
        ["Viewer", "Movies", false, undefined],
    ]) {
        call("join", { name: "Viewer", room: "Movies" });
        const view = receive({ Hello: { ...hello, [key]: "opaque",
            features: { ...hello.features, sorotteReadinessV2: true } } });
        assert(!JSON.stringify(view).includes("opaque"));
        call("retry", { attempt: 1 });
        const request = call("join", { name, room, reconnect });
        assert.equal(request.Hello[key], expected);
        assert.equal(request.Hello.features[key], undefined);
    }
});

test("a remote receives participant status without offering a playback barrier", () => {
    const { features } = call("join", { name: "Remote", room: "Movies", remote: true }).Hello;
    assert.equal(features.sorotteParticipantStatusV1, true);
    assert.equal(features.sorottePlaybackBarrierV1, undefined);
    assert.equal(features.sorotteRemoteOnly, true);
});

test("a guest uses its offered readiness mode and keeps the pre-Hello playlist and epoch", () => {
    const request = call("join", { name: "Viewer", room: "Movies" });
    assert.equal(request.Hello.features.sorotteReadinessV2, true);
    receive({ Set: { playlistChange: { files: ["a.mkv", file.name],
        sorottePlexPlaylistUris: [null, uri], sorottePlaylistEpoch: 4 } } });
    const { playlist } = receive({ Set: { playlistIndex: { index: 1, sorottePlaylistEpoch: 5 } } });
    assert.equal(playlist.items[1].key, uri);
    receive({ Hello: hello });
    assert.equal(request.Hello.features.sorottePlaybackBarrierV1, true);
    assert.equal(request.Hello.features.sorotteParticipantStatusV1, true);
    assert.equal(call("ready")[0].Set.ready.isReady, true);
    assert.equal(call("chat", { text: "one\ntwo" }).Chat, "onetwo");
    assert.equal(call("select", { index: 99 }), null);
    assert.deepEqual(call("select", { index: 0 }).Set.playlistIndex,
        { index: 0, sorotteExpectedPlaylistIndex: 1, sorotteExpectedPlaylistEpoch: 5 });
    const { message: [message] } = call("append", { files: [{ name: "c.mkv" }] });
    assert.deepEqual(message.Set.playlistChange.sorottePlexPlaylistUris, [null, uri, null]);
    assert.equal(message.Set.playlistIndex, undefined);
});

test("a legacy playlist keeps both edit frames while Sorotte uses one transaction", () => {
    for (const modern of [false, true]) {
        call("join", { name: "Viewer", room: "Movies" });
        receive({ Hello: { ...hello, features: { sharedPlaylists: true, sorotteReadinessV2: modern, sorottePlaybackBarrierV1: modern } } });
        const { message } = call("append", { files: [{ name: "first.mkv" }] });
        assert.equal(message.length, modern ? 1 : 2);
        assert.deepEqual(message[0].Set.playlistChange.files, ["first.mkv"]);
        assert.equal(message.at(-1).Set.playlistIndex.index, 0);
    }
});

test("YouTube links preserve desktop playlist keys, normalize new entries and skip media search", () => {
    call("join", { name: "Viewer", room: "Movies" });
    const short = "https://youtu.be/abcDEF12_3-?t=30";
    receive({ Set: { playlistChange: { files: [short, file.name],
        sorottePlexPlaylistUris: [null, uri], sorottePlaylistEpoch: 1 } } });
    const { playlist } = receive({ Set: { playlistIndex: { index: 0, sorottePlaylistEpoch: 2 } } });
    receive({ Hello: hello });
    assert.equal(playlist.items[0].key, short);
    assert.equal(playlist.items[0].youtube, "abcDEF12_3-");
    assert.equal(roomVideo(playlist.items[0], [file]), null);
    assert.equal(call("addYoutube", { url: "https://youtube.com/watch?v=abcDEF12_3-" }).message, undefined);
    for (const url of ["file:///movie", "https://youtu.be.evil.invalid/abcDEF12_3-", "https://youtube.com/playlist?list=music"]) {
        assert.match(call("addYoutube", { url }).error, /one YouTube video/);
    }
    const { message: [message] } = call("addYoutube", { url: "https://youtu.be/M7lc1UVf-VE?si=private&list=private" });
    assert.deepEqual(message.Set.playlistChange.files, [short, file.name, "https://www.youtube.com/watch?v=M7lc1UVf-VE"]);
    assert.deepEqual(message.Set.playlistChange.sorottePlexPlaylistUris, [null, uri, null]);
    assert.equal(message.Set.playlistIndex, undefined);
});

test("late or untagged updates cannot replace an accepted playback revision, even on the same clock tick", () => {
    call("join", { name: "Viewer", room: "Movies" });
    receive({ Hello: hello });
    const state = (revision, position) => receive({ State: { playstate: {
        paused: true, position, sorotteTransportRevision: revision,
    } } });
    assert.equal(state(9, 61).playback.position, 61);
    assert.equal(state(8, 4).playback, undefined);
    assert.equal(state(undefined, 6).playback, undefined);
    const [command] = call("transport", { paused: true, position: 75, seek: true });
    assert.equal(command.State.playstate.sorotteTransportRevision, 9);
    call("join", { name: "Viewer", room: "New" });
    receive({ Hello: { ...hello, room: { name: "New" } } });
    assert.equal(state(1, 0).playback.position, 0);
});

test("the session projects the running room clock and holds a pause during a media load", () => {
    call("join", { name: "Viewer", room: "Movies" });
    receive({ Hello: hello });
    const { playback } = receive({ State: { playstate: { paused: false, position: 11 } } }, 2);
    assert.equal(core.room_position(5), playback.position + 3);
    receive({ State: { playstate: { paused: true, position: 15 } } }, 6);
    assert.equal(core.room_position(12), 15);
});

test("a revised running clock realigns an embed even without a wire seek flag", () => {
    call("join", { name: "Viewer", room: "Movies" });
    receive({ Hello: hello });
    call("attach", { file, streaming: false, youtube: true, initiate: false, now: 1 });
    const clock = (now, position, revision = 3) => receive({ State: { playstate: {
        paused: false, position, sorotteTransportRevision: revision, setBy: "Desktop",
    } } }, now).playback;
    clock(1, 0);
    assert(!clock(15, 14.1).doSeek); // Elapsed time is not a seek.
    assert.equal(clock(16, 320, 2), undefined);
    assert.equal(clock(16, 320).doSeek, true);
    assert(!clock(17, 321).doSeek);
    assert.equal(clock(18, 120).doSeek, true);
    assert(!clock(19, 121).doSeek);
});

test("a pause owns the revision until accepted, then the latest seek uses its successor", () => {
    for (const actor of ["Viewer", "Peer"]) {
        call("join", { name: "Viewer", room: "Movies" });
        receive({ Hello: hello });
        receive({ State: { playstate: { paused: false, position: 10, sorotteTransportRevision: 3 } } });
        const pause = call("transport", { paused: true, position: 11, seek: false }).at(-1).State;
        assert.deepEqual(pause.ignoringOnTheFly, { client: 1 });
        core.sample(1, 11, 0, 1, 0, 1);
        for (const position of [40, 98]) {
            assert.deepEqual(call("transport", { paused: false, position, seek: true }), []);
        }
        const { reply } = receive({ State: {
            playstate: { paused: true, position: 11, doSeek: false, setBy: actor,
                sorotteTransportRevision: 5, sorotteAcceptedTransportBase: 3 },
            ignoringOnTheFly: { client: 1, server: 7 },
        } });
        assert.deepEqual(reply[0].State.ignoringOnTheFly, { server: 7 });
        if (actor === "Peer") assert.equal(reply.length, 1);
        else assert.deepEqual(reply[1].State.playstate, {
            paused: true, doSeek: true, position: 98, sorotteTransportRevision: 5,
            sorotteQueuedTransport: { room: "Movies", membershipEpoch: null, transportRevision: 5 },
        });
    }
});

test("playing seek receipts distinguish a projected target from a correction", () => {
    for (const [marker, allowed] of [[20, true], [undefined, true], [null, false], [19.99, false]]) {
        call("join", { name: "Viewer", room: "Movies" });
        receive({ Hello: hello });
        receive({ State: { playstate: { paused: false, position: 2, sorotteTransportRevision: 3 } } });
        call("transport", { paused: false, position: 20, seek: true });
        assert.deepEqual(call("transport", { paused: true, position: 2, seek: false }), []);
        const { reply } = receive({ State: {
            playstate: { paused: false, position: 20.012, doSeek: true, setBy: "Viewer",
                sorotteTransportRevision: 4, sorotteAcceptedSeek: marker },
            ignoringOnTheFly: { client: 1, server: 4 }, ping: { serverRtt: 0.024 },
        } });
        const pauses = reply.filter(frame => frame.State?.playstate?.paused);
        assert.equal(pauses.length, Number(allowed));
        if (allowed) assert.equal(pauses[0].State.playstate.position, 20.012);
    }
});

test("a seek cannot replenish the embed retry budget, but playback can", () => {
    core.reset_watch(true);
    assert.equal(core.watch_embed(0, 1, false), 0);
    assert.equal(core.watch_embed(7, 1, false), 1);
    core.reset_watch(false);
    assert.equal(core.watch_embed(10, 1, true), 0);
    core.embed_seek();
    assert.equal(core.watch_embed(16, 100, true), 0);
    assert.equal(core.watch_embed(17, 100, true), 2);
    assert.equal(core.watch_embed(18, 100.5, true), 0);
    assert.equal(core.watch_embed(25, 100.5, true), 1);
});

test("a full Plex page without a total cannot establish uniqueness", async () => {
    const row = part(1, "Renamed.mkv");
    const others = Array.from({ length: 15 }, (_, i) => part(i + 2, "Other.mkv", 123250, 5));
    const get = results([], [row, ...others]);
    const noTotal = async path => {
        const page = await get(path);
        delete page.totalSize;
        return page;
    };
    assert.equal((await findCopy(target, noTotal)).match, undefined);
    assert.equal((await findCopy(target, get)).match.name, "Renamed.mkv");
});

test("publishing a file keeps the desktop roster refresh after the file message", () => {
    call("join", { name: "Viewer", room: "Movies" });
    receive({ Hello: hello });
    const [publish, refresh] = call("publish", { file });
    assert.equal(publish.Set.file.name, file.name);
    assert.ok("List" in refresh);
});

test("a seek can carry a later Play across its own accepted revision exactly once", () => {
    for (const mismatch of ["none", "author", "counter", "position", "revision", "kind", "selection", "cancel"]) {
        call("join", { name: "Viewer", room: "Movies" });
        receive({ Hello: hello });
        receive({ State: { playstate: { paused: true, position: 1, sorotteTransportRevision: 9 } } });
        const [seek] = call("transport", { paused: true, position: 23, seek: true });
        assert.equal(seek.State.ignoringOnTheFly.client, 1);
        assert.deepEqual(call("transport", { paused: false, position: 1, seek: false }), []);
        if (mismatch === "selection") {
            receive({ Set: { playlistChange: { files: ["other.mkv"], sorottePlaylistEpoch: 8 } } });
        }
        if (mismatch === "cancel") {
            assert.deepEqual(call("transport", { paused: true, position: 1, seek: false }), []);
        }
        const echo = { State: {
            playstate: { paused: true, position: mismatch === "position" ? 22 : 23,
                doSeek: mismatch !== "kind", sorotteTransportRevision: mismatch === "revision" ? 11 : 10,
                setBy: mismatch === "author" ? "Peer" : "Viewer" },
            ignoringOnTheFly: { server: 5, client: mismatch === "counter" ? 2 : 1 },
        } };
        const { reply } = receive(echo);
        assert.deepEqual(reply[0].State.ignoringOnTheFly, { server: 5 });
        const plays = reply.filter(frame => frame.State?.playstate);
        if (mismatch === "none") {
            assert.equal(plays.length, 1);
            const state = plays[0].State.playstate;
            assert.equal(state.sorotteTransportRevision, 10);
            assert.equal(state.position, 23);
            assert.equal(state.paused, false);
        } else assert.deepEqual(plays, [], mismatch);
        assert.ok(!receive(echo).reply.some(frame => frame.State?.playstate));
    }
});

test("a reused counter on the same revision cannot authorize delayed Play", () => {
    call("join", { name: "Viewer", room: "Movies" });
    receive({ Hello: hello });
    receive({ State: { playstate: { paused: true, position: 1, sorotteTransportRevision: 9 } } });
    const seek = () => call("transport", { paused: true, position: 23, seek: true })[0].State;
    assert.equal(seek().ignoringOnTheFly.client, 1);
    receive({ State: { ignoringOnTheFly: { server: 7 } } });
    assert.equal(seek().ignoringOnTheFly.client, 1);
    call("transport", { paused: false, position: 1, seek: false });
    const stale = receive({ State: {
        playstate: { paused: true, position: 23, doSeek: true, setBy: "Viewer", sorotteTransportRevision: 10 },
        ignoringOnTheFly: { server: 8, client: 1 },
    } });
    assert.ok(!stale.reply.some(frame => frame.State?.playstate));
});

test("watch reporting shares the desktop pause, seek, stop and heartbeat policy", async () => {
    const tick = (state, time, now, previous) => call("timeline", { key: "99", state, time, now, duration: 90, previous });
    const first = tick("playing", 2.5, 0);
    assert.deepEqual(Object.fromEntries(first.query), { ratingKey: "99", state: "playing", time: "2500", duration: "90000" });
    assert.equal(tick("playing", 3, 1, first.previous), null);
    assert(tick("playing", 3, 10, first.previous));
    assert(tick("playing", 19, 1, first.previous));
    const paused = tick("paused", 3, 1, first.previous);
    assert(tick("stopped", 3, 1, paused.previous));
    const { streamOptions } = await import("../crates/sorotte-web/static/plex-playback.js");
    const args = streamOptions({ plex: { key: "99" }, mediaIndex: 2, quality: "720", client: "test" }, "session");
    assert.equal(args.get("mediaIndex"), "2");
    assert.equal(args.get("videoResolution"), "1280x720");
    assert.equal(args.get("path"), "/library/metadata/99");
    assert(!args.has("X-Plex-Token"));
});

test("watch progress only starts on playback and sends ordered events to the selected Plex server", async t => {
    const { progress } = await import("../crates/sorotte-web/static/plex-playback.js");
    const sent = [];
    const original = globalThis.fetch;
    t.after(() => { globalThis.fetch = original; });
    globalThis.fetch = async (input, options) => {
        sent.push({ url: new URL(input), options });
        return { ok: true };
    };
    const reporter = progress({
        plex: { key: "99" }, client: "test",
        url: "https://test.plex.direct/library/parts/1/episode?X-Plex-Token=private",
    }, assert.fail);
    const video = { paused: true, currentTime: 1, duration: 120, readyState: 3 };
    reporter.sample(video);
    reporter.stop();
    video.paused = false;
    reporter.sample(video);
    reporter.sample(video);
    video.paused = true;
    reporter.sample(video);
    reporter.stop();
    reporter.stop();
    await new Promise(resolve => setImmediate(resolve));
    assert.deepEqual(sent.map(({url}) => url.searchParams.get("state")), ["playing", "paused", "stopped"]);
    for (const { url, options } of sent) {
        assert.equal(url.origin + url.pathname, "https://test.plex.direct/:/timeline");
        assert.equal(url.searchParams.get("ratingKey"), "99");
        assert.equal(options.headers["X-Plex-Token"], "private");
        assert.equal(options.redirect, "error");
        assert(!url.searchParams.has("X-Plex-Token"));
    }
});

test("failed Plex reports retry the latest sample, and reopening supersedes failed stops", async t => {
    const { progress, forgetProgress } = await import("../crates/sorotte-web/static/plex-playback.js");
    const original = globalThis.fetch;
    const timers = new Map();
    const schedule = globalThis.setTimeout, clear = globalThis.clearTimeout;
    const flush = () => new Promise(resolve => setImmediate(resolve));
    globalThis.setTimeout = (fn, delay) => { timers.set(fn, delay); return fn; };
    globalThis.clearTimeout = id => timers.delete(id);
    t.after(() => {
        forgetProgress();
        globalThis.fetch = original;
        globalThis.setTimeout = schedule;
        globalThis.clearTimeout = clear;
    });
    const sent = [], warnings = [];
    let fail = true, release;
    globalThis.fetch = async input => {
        const args = new URL(input).searchParams;
        sent.push([args.get("state"), Number(args.get("time"))]);
        if (sent.length === 1) await new Promise(resolve => { release = resolve; });
        return { ok: !fail };
    };
    const create = () => progress({ plex: {key: "77", machine: "home"}, client: "test",
        url: "https://test.plex.direct/library/parts/5/video?X-Plex-Token=test" }, warning => warnings.push(warning));
    const video = { paused:false, currentTime:1, duration:120, readyState:3 };
    const first = create();
    first.sample(video);
    await flush();
    video.currentTime = 1.5;
    first.sample(video);
    release();
    await flush();
    assert.equal(warnings.length, 1);
    video.currentTime = 2;
    first.sample(video);
    await flush();
    assert.deepEqual(sent, [["playing",1000]]);
    const runRetry = async delay => {
        const [retry] = timers.keys();
        assert.equal(timers.get(retry), delay);
        timers.delete(retry);
        retry();
        await flush();
    };
    fail = false;
    await runRetry(1000);
    assert.deepEqual(sent.at(-1), ["playing",2000]);
    fail = true;
    first.stop();
    await flush();
    fail = false;
    await runRetry(10000);
    assert.deepEqual(sent.slice(-2), [["stopped",2000],["stopped",2000]]);
    const second = create();
    second.sample(video);
    await flush();
    fail = true;
    second.stop();
    await flush();
    assert.equal(timers.size,1);
    fail = false;
    const resumed = create();
    resumed.sample({...video, currentTime:4});
    await flush();
    assert.equal(timers.size,0);
    assert.deepEqual(sent.at(-1), ["playing",4000]);
    fail = true;
    resumed.stop();
    await flush();
    forgetProgress();
    assert.equal(timers.size,0);
});

test("Plex conversion obtains a decision, confines tokens to that server and stops once", async t => {
    const { transcode } = await import("../crates/sorotte-web/static/plex-playback.js");
    const original = globalThis.fetch;
    t.after(() => {
        globalThis.fetch = original;
        delete globalThis.window;
        delete globalThis.document;
    });
    const sent = [];
    let engine, failures = 0;
    class Hls {
        static isSupported() { return true; }
        static Events = { ERROR: "error" };
        constructor(options) { this.options = options; engine = this; }
        on() {}
        loadSource(url) { this.manifest = new URL(url); }
        attachMedia() {}
        destroy() { this.destroyed = true; }
    }
    globalThis.window = Object.assign(new EventTarget(), { Hls });
    let loads = 0;
    globalThis.document = { createElement: () => ({ remove() {} }), head: { append: script => {
        if (++loads === 1) script.onerror();
        else script.onload();
    } } };
    globalThis.fetch = async (input, options) => {
        sent.push({ url: new URL(input), options });
        return Response.json({ MediaContainer: { generalDecisionCode: 1001 } });
    };
    const convert = () => transcode({}, {
        plex: { key: "42" }, client: "device", mediaIndex: 1, quality: "720",
        url: "https://test.plex.direct/library/parts/2/episode?X-Plex-Token=private",
    }, () => { failures++; });
    const first = convert();
    await new Promise(resolve => setImmediate(resolve));
    assert.equal(failures, 1);
    first();
    sent.length = failures = 0;
    const stop = convert();
    assert.equal(loads, 2, "a later Plex session must retry the HLS script");
    assert.equal(sent.length, 1);
    assert(sent[0].url.pathname.endsWith("/decision"));
    assert.equal(sent[0].options.redirect, "error");
    assert.equal(engine, undefined);
    await new Promise(resolve => setImmediate(resolve));
    assert.equal(failures, 0);
    const session = sent[0].url.searchParams.get("session");
    assert(session);
    assert.equal(engine.manifest.searchParams.get("session"), session);
    assert.equal(engine.manifest.searchParams.get("mediaIndex"), "1");
    assert(!engine.manifest.searchParams.has("X-Plex-Token"));
    const request = { open(method, url) { this.url = new URL(url); } };
    const { xhrSetup } = engine.options;
    assert.throws(() => xhrSetup(request, "https://other.plex.direct/video/:/transcode/universal/x"));
    assert.throws(() => xhrSetup(request, "https://test.plex.direct/library/parts/3/video"));
    assert.equal(request.url, undefined);
    xhrSetup(request, engine.manifest.href);
    assert.equal(request.url.searchParams.get("X-Plex-Token"), "private");
    window.dispatchEvent(new Event("pagehide"));
    stop();
    assert(engine.destroyed);
    assert.equal(sent.length, 2);
    assert(sent[1].url.pathname.endsWith("/stop"));
    assert.equal(sent[1].url.searchParams.get("session"), session);
});
