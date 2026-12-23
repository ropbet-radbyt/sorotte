import { call } from "./core.js";
import { savedFolders } from "./storage.js";

// Index basenames only. Resolve a file handle when its name is requested, so
// scanning a large library doesn't have to open every video to read its size.
const video = /\.(?:mkv|mp4|m4v|mov|webm|ogv|avi|mpg|mpeg|ts|m2ts|wmv|flv)$/i;
const fold = name => name.normalize("NFC").toLowerCase();

export function indexFile(index, entry, depth = 1) {
    if (!video.test(entry.name)) return;
    const key = fold(entry.name);
    if (!index.has(key)) index.set(key, []);
    index.get(key).push({ entry, depth });
}

// Only inspect the duration of a unique size candidate. This detached
// element never plays, uploads, or changes the active room clock.
async function durationMillis(file, signal) {
    const video = document.createElement("video");
    const url = URL.createObjectURL(file);
    try {
        return await new Promise(resolve => {
            const stop = () => finish(0);
            const timer = setTimeout(stop, 10000);
            function finish(value) {
                clearTimeout(timer);
                signal?.removeEventListener("abort", stop);
                resolve(value);
            }
            video.preload = "metadata";
            video.onloadedmetadata = () => finish(Number.isFinite(video.duration) ? Math.round(video.duration * 1000) : 0);
            video.onerror = stop;
            signal?.addEventListener("abort", stop, { once: true });
            video.src = url;
        });
    } finally {
        video.removeAttribute("src");
        video.load();
        URL.revokeObjectURL(url);
    }
}

// Store sizes on scan entries, not File objects for the entire library.
// A rescan replaces the entries. Reopen the selected file to check its size.
async function sameSize(target, roots, signal) {
    // A skipped directory could contain a second file of the same size.
    if (roots.some(root => root.needsAccess || root.incomplete)) return null;
    const hits = [];
    function* entries() {
        for (const [order, root] of roots.entries()) {
            for (const batch of root.index.values()) {
                for (const item of batch) yield { item, order };
            }
        }
    }
    const queue = entries();
    let incomplete = false;
    async function worker() {
        while (!incomplete && hits.length < 2) {
            signal?.throwIfAborted();
            const next = queue.next();
            if (next.done) return;
            const { item, order } = next.value;
            const { entry, depth } = item;
            try {
                // A file handle may refer to a completed download or replacement
                // since the last lookup. A previous size cannot rule it out.
                const file = entry.getFile ? await entry.getFile() : entry;
                if (file.size === target.size) hits.push({ file, order, depth });
            } catch { incomplete = true; }
        }
    }
    await Promise.all(Array.from({ length: 12 }, worker));
    signal?.throwIfAborted();
    return incomplete ? null : hits;
}

export async function localMatch(target, roots, signal, probe = durationMillis) {
    const copies = [], files = [];
    let unreadable = false;
    // Use the same Unicode form for ranking as for the folder index. Keep
    // the original name and File object for playback and display.
    const aliases = (target.aliases?.length ? target.aliases : [target.name]).map(name => name.normalize("NFC"));
    const names = new Set(aliases.map(fold));
    for (const [order, root] of roots.entries()) {
        for (const key of names) {
            for (const { entry, depth } of root.index.get(key) || []) {
                let file;
                try { file = entry.getFile ? await entry.getFile() : entry; }
                catch { unreadable = true; continue; }
                const { name, size } = file;
                files.push({ name: name.normalize("NFC"), size, root: order, depth });
                copies.push({ file, name, size, folder: root.name });
            }
        }
    }
    const match = call("local", { target: { ...target, aliases }, files });
    if (match.index != null) return { copy: copies[match.index] };
    if (match.ambiguous || target.conflict) return match;
    const miss = unreadable ? { message: "A matching file couldn’t be opened. Rescan its folder." } :
        files.length ?
            { message: "The filename matches, but the file size differs." } : match;
    if (!match.trySize) return miss;
    const hits = await sameSize(target, roots, signal);
    if (!hits) return { message: "Some files couldn’t be checked. Rescan the folder before matching by size." };
    if (!hits.length) return miss;
    const duration = hits.length === 1 ? await probe(hits[0].file, signal) : 0;
    signal?.throwIfAborted();
    const fallback = call("local", { target, files: hits.map(({ file, depth, order }) => ({
        name: file.name, size: file.size, root: order, depth, duration,
    })) });
    if (fallback.index == null) return fallback.ambiguous ? fallback :
        { message: duration ? "The file size matches, but the duration differs." : "Couldn’t verify the duration of a possible match." };
    const { file, order } = hits[fallback.index];
    return { copy: { file, name: file.name, size: file.size, folder: roots[order].name } };
}

// Adapt dropped directory entries in browsers without File System Access.
// A reader can return small batches. Only an empty batch ends the directory.
function tabDirectory(directory) {
    return {
        kind: "directory", name: directory.name,
        async *values() {
            const reader = directory.createReader();
            while (true) {
                const entries = await new Promise((resolve, reject) => reader.readEntries(resolve, reject));
                if (!entries.length) return;
                for (const entry of entries) {
                    if (entry.isDirectory) yield tabDirectory(entry);
                    else if (entry.isFile) yield {
                        kind: "file", name: entry.name,
                        getFile: () => new Promise((resolve, reject) => entry.file(resolve, reject)),
                    };
                }
            }
        },
    };
}

// Ask for both representations while the drop event is live. A browser may
// expose the handle API but leave it pending even for a readable folder.
function droppedDirectory(item, remember) {
    const entry = item.webkitGetAsEntry?.();
    const fallback = entry?.isDirectory ? tabDirectory(entry) : null;
    if (entry?.isFile || (!remember && fallback) || !item.getAsFileSystemHandle) {
        return Promise.resolve(fallback);
    }
    try {
        const handle = item.getAsFileSystemHandle();
        return new Promise(resolve => {
            const timeout = setTimeout(() => resolve(fallback), 2000);
            handle.then(value => resolve(value?.kind === "directory" ? value : fallback),
                () => resolve(fallback)).finally(() => clearTimeout(timeout));
        });
    } catch { return Promise.resolve(fallback); }
}

export function createFolders(changed) {
    const el = id => document.getElementById(id);
    const roots = [];
    const canPick = typeof window.showDirectoryPicker === "function";
    // Brave exposes getAsFileSystemHandle when the picker flag is enabled,
    // but on a drop it can stall and block further input. Use directory
    // entries for this tab and reserve persistent access for the picker.
    const brave = Boolean(navigator.brave);
    const remember = () => canPick && el("rememberFolder").checked;
    let restoring = true;
    let adding = 0;
    let lastOrder = 0;
    const info = text => { el("folderInfo").textContent = text; };

    function button(label, run) {
        const control = document.createElement("button");
        control.textContent = label;
        control.onclick = run;
        return control;
    }

    function render() {
        const list = el("folders");
        list.replaceChildren();
        for (const root of roots) {
            const row = document.createElement("li");
            const name = document.createElement("div");
            name.textContent = root.name;
            const status = document.createElement("small");
            status.textContent = root.status + (root.busy || root.removing ? "" : root.saved ? " · Saved" : " · This tab");
            name.append(status);
            row.append(name);
            if (root.handle && !root.busy && !root.removing) {
                row.append(button(root.needsAccess ? "Allow access" : "Rescan", () => scan(root, true)));
            }
            if (!root.removing && !root.saving) row.append(button("Remove", async () => {
                root.removing = true;
                render();
                if (root.saved) {
                    try { await savedFolders(store => store.delete(root.id)); }
                    catch {
                        root.removing = false;
                        info("Couldn’t forget this folder. Check browser storage and try again.");
                        render();
                        return;
                    }
                }
                roots.splice(roots.indexOf(root), 1);
                render();
            }));
            list.append(row);
        }
        changed();
    }

    async function scan(root, prompt = false) {
        root.busy = true;
        root.incomplete = false;
        root.status = "Scanning…";
        root.index.clear();
        render();
        let count = 0;
        async function walk(dir, depth = 1) {
            for await (const entry of dir.values()) {
                if (root.removing) return;
                if (entry.kind === "directory") {
                    try { await walk(entry, depth + 1); }
                    catch { root.incomplete = true; }
                } else if (video.test(entry.name)) {
                    indexFile(root.index, entry, depth);
                    count++;
                }
            }
        }
        try {
            const mode = { mode: "read" };
            const handle = root.handle;
            const permission = !handle.queryPermission ? "granted" :
                await (prompt ? handle.requestPermission(mode) : handle.queryPermission(mode));
            root.needsAccess = permission !== "granted";
            if (root.needsAccess) root.status = "Waiting for permission";
            else {
                await walk(handle);
                root.status = count + (count === 1 ? " video" : " videos");
                if (root.incomplete) root.status += " · Scan incomplete. Check subfolder access and rescan.";
            }
        } catch {
            root.incomplete = true;
            root.index.clear();
            root.status = "Couldn’t read this folder. Check access and retry.";
        } finally {
            root.busy = false;
            render();
        }
    }

    async function add(handle, persist) {
        let root;
        for (const candidate of roots) {
            if (candidate.handle?.isSameEntry && handle.isSameEntry && await handle.isSameEntry(candidate.handle)) {
                if (candidate.busy || candidate.removing) return;
                root = candidate;
                break;
            }
        }
        if (!root) {
            root = { handle, name: handle.name, index: new Map() };
            roots.push(root);
        }
        if (persist && !root.saved && handle.queryPermission) {
            lastOrder = Math.max(lastOrder + 1, Date.now());
            root.id = crypto.randomUUID();
            root.busy = true;
            root.status = "Saving…";
            root.saving = true;
            render();
            const record = { handle, id: root.id, order: lastOrder };
            try {
                await savedFolders(store => store.put(record, root.id));
                root.saved = true;
            } catch { info("Couldn’t save folder access. This folder is available in this tab only."); }
            root.saving = false;
        } else if (persist && !root.saved) {
            info("Dropped folder available in this tab only. Try Choose folder to remember it.");
        }
        scan(root);
    }

    async function addAll(promises, persist) {
        adding++;
        info("Opening folders…");
        render();
        try {
            const directories = (await Promise.all(promises)).filter(Boolean);
            await restored;
            info(directories.length ? "" : "Drop a folder here. To add individual videos, use the room playlist.");
            for (const folder of directories) await add(folder, persist);
        } catch {
            info("Couldn’t open that folder. Check access or try the folder picker.");
            el("alternatePicker").hidden = false;
        } finally {
            adding--;
            render();
        }
    }

    el("addFolder").hidden = el("folderPreference").hidden = !canPick;
    el("alternatePicker").hidden = canPick;
    el("braveHelp").hidden = canPick && !brave;
    el("temporaryFolders").hidden = canPick && !brave;
    if (canPick && brave) {
        el("temporaryFolders").textContent = "Drops last for this tab only. Use Choose folder to remember a folder in Brave.";
    }
    el("addFolder").onclick = async () => {
        info("");
        try {
            const handle = await window.showDirectoryPicker({ id: "sorotte-media", mode: "read" });
            await addAll([handle], remember());
        } catch (error) {
            if (error.name !== "AbortError") {
                el("alternatePicker").hidden = false;
                info("Couldn’t open that folder. Try dropping it here or use the tab-only picker.");
            }
        }
    };

    const drop = el("folderDrop");
    const sources = el("sources");
    sources.ondragover = event => {
        if (!event.dataTransfer.types.includes("Files")) return;
        event.preventDefault();
        event.dataTransfer.dropEffect = "copy";
        drop.classList.add("active");
    };
    sources.ondragleave = event => {
        if (!sources.contains(event.relatedTarget)) drop.classList.remove("active");
    };
    sources.ondrop = event => {
        event.preventDefault();
        drop.classList.remove("active");
        const persist = remember() && !brave;
        const items = Array.from(event.dataTransfer.items).filter(item => item.kind === "file");
        addAll(items.map(item => droppedDirectory(item, persist)), persist);
    };

    el("sessionFolder").onclick = () => el("directory").click();
    el("directory").onchange = event => {
        const files = event.target.files;
        if (!files.length) return;
        const name = files[0].webkitRelativePath.split("/")[0];
        const index = new Map();
        for (const file of files) indexFile(index, file, file.webkitRelativePath.split("/").length - 1);
        event.target.value = "";
        const count = [...index.values()].reduce((n, items) => n + items.length, 0);
        roots.push({ name, index, status: count + (count === 1 ? " video" : " videos") });
        info("");
        render();
    };

    const restored = savedFolders(store => store.getAll()).then(rows => {
        // IndexedDB returns UUID key order. Existing folders keep their order.
        rows.sort((a, b) => (a.order || 0) - (b.order || 0));
        for (const { id, handle, order = 0 } of rows) {
            lastOrder = Math.max(lastOrder, order);
            if (!handle || roots.some(root => root.id === id)) continue;
            const root = { id, handle, name: handle.name, saved: true, index: new Map() };
            roots.push(root);
            scan(root);
        }
    }).catch(() => info("Saved folders aren’t available. You can still add a folder for this tab."))
        .finally(() => { restoring = false; render(); });

    return {
        get busy() { return restoring || adding > 0 || roots.some(root => root.busy || root.removing); },
        get count() { return roots.length; },
        get needsAccess() { return roots.some(root => root.needsAccess); },
        match: (target, signal) => localMatch(target, roots, signal),
    };
}
