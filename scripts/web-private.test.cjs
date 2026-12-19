const test = require("node:test");
const assert = require("node:assert/strict");
const { candidateParts, sameContent, verifiedPart, room } = require("./web-private.cjs");

test("hosted verification rejects insecure or ambiguous origins before connecting", async () => {
    const { checkHosted } = require("./web-qa-profile.cjs");
    for (const site of ["http://watch.example", "https://watch.example/room", "https://user@watch.example",
        "https://watch.example?destination=other", "https://watch.example#room=other"]) {
        await assert.rejects(checkHosted(site), /canonical HTTPS origin/);
    }
});

test("every private scenario uses a fresh bounded QA room", () => {
    const rooms = new Set(Array.from({ length: 100 }, room));
    assert.equal(rooms.size, 100);
    for (const name of rooms) assert.match(name, /^Sorotte-QA-[0-9a-f]{20}$/);
});

test("consider only same-size single-file episodes for byte verification", () => {
    const target = { name: "Approved [01].mkv", size: 345 };
    const part = { file: "/media/" + target.name, size: "345", key: "/library/parts/90/video.mkv" };
    const item = { type: "episode", ratingKey: "95", Media: [{ Part: [part] }] };
    const check = (extra, fields) => candidateParts({ Metadata: [
        { ...item, Media: [{ Part: [{ ...part, ...extra }] }], ...fields },
    ] }, target);
    assert.equal(check({})[0].key, part.key);
    assert.equal(check({ file: "F:\\Videos\\" + target.name }).length, 1);
    assert.equal(check({ file: "renamed.mkv" })[0].name, "renamed.mkv");
    assert.equal(check({ key: "/library/parts/90/123456/file.mkv" }).length, 1);
    for (const other of [{ file: "" }, { size: 346 }, { key: "/library/parts/90/../other" },
        { key: "https://other.invalid/video" }, { key: part.key + "?secret" }]) {
        assert.deepEqual(check(other), []);
    }
    assert.deepEqual(check({}, { type: "movie" }), []);
    assert.deepEqual(check({}, { Media: [{ Part: [part, part] }] }), []);
});
test("range guard rejects changed contents, ignored ranges and mismatched lengths", async t => {
    const fs = require("node:fs");
    const path = require("node:path");
    const folder = fs.mkdtempSync(path.join(require("node:os").tmpdir(), "qa-bytes-"));
    const file = path.join(folder, "episode");
    const size = 131072;
    const target = { file, size };
    const data = Buffer.alloc(size);
    data.fill(1, 65536);
    fs.writeFileSync(file, data);
    t.after(() => {
        fs.unlinkSync(file);
        fs.rmdirSync(folder);
    });
    const request = async (_, { headers, redirect }) => {
        assert.equal(redirect, "error");
        const start = Number(headers.Range.slice(6).split("-")[0]);
        return new Response(data.subarray(start, start + 65536), {
            status: 206, headers: { "content-length": "65536",
                "content-range": headers.Range.replace("=", " ") + "/" + size },
        });
    };
    assert.equal(await sameContent("", target, request), true);
    target.verified = new Map();
    const url = new URL("https://test.plex.direct/library/parts/1/episode?X-Plex-Token=test");
    const part = { episode: "1", mediaIndex: 0 };
    assert(await verifiedPart(url, part, target, request));
    data[size - 1]++;
    // Only the exact same part in the same run can reuse the checked ranges.
    assert(await verifiedPart(url, part, target, request));
    assert(!await verifiedPart(url, { ...part, mediaIndex: 1 }, target, request));
    assert(!await verifiedPart(url, { ...part, episode: "2" }, target, request));
    assert(!await verifiedPart(url, part, { ...target, verified: new Map() }, request));
    url.searchParams.set("X-Plex-Token", "different");
    assert(!await verifiedPart(url, part, target, request));
    assert.equal(await sameContent("", target, request), false);
    assert.equal(await sameContent("", { file, size: size + 1 }, request), false);
    assert.equal(await sameContent("", target, async () => new Response(data)), false);
});
