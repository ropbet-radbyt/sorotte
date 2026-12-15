import { call } from "./core.js";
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

export async function localMatch(target, roots) {
    const copies = [], files = [];
    const names = new Set((target.aliases?.length ? target.aliases : [target.name]).map(fold));
    for (const [order, root] of roots.entries()) {
        for (const key of names) {
            for (const { entry, depth } of root.index.get(key) || []) {
                let file;
                try { file = entry.getFile ? await entry.getFile() : entry; }
                catch { continue; }
                const { name, size } = file;
                files.push({ name, size, root: order, depth });
                copies.push({ file, name, size, folder: root.name });
            }
        }
    }
    const match = call("local", { target, files });
    return match.index == null ? match : { copy: copies[match.index] };
}

// Only directory handles are stored. The index lives in memory and is rebuilt
// after the browser confirms read permission for this origin.
function savedFolders(action) {
    return new Promise((resolve, reject) => {
        const request = indexedDB.open("sorotte-folders", 1);
        request.onupgradeneeded = () => request.result.createObjectStore("folders");
        request.onerror = () => reject(request.error);
        request.onsuccess = () => {
            const db = request.result;
            try {
                const tx = db.transaction("folders", "readwrite");
                const result = action(tx.objectStore("folders"));
                tx.oncomplete = () => resolve(result.result);
                tx.onabort = () => reject(tx.error);
            } catch (error) { reject(error); }
            finally { db.close(); }
        };
    });
}

export function createFolders(changed) {
    const el = id => document.getElementById(id);
    const roots = [];
    let restoring = true;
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
            status.textContent = root.status;
            name.append(status);
            row.append(name);
            if (root.handle && !root.busy && !root.removing) {
                row.append(button(root.needsAccess ? "Allow access" : "Rescan", () => scan(root, true)));
            }
            if (!root.removing && !root.saving) row.append(button("Remove", async () => {
                root.removing = true;
                root.status = "Removing…";
                render();
                if (root.handle) {
                    try { await savedFolders(store => store.delete(root.id)); }
                    catch { info("Couldn’t remove this folder from browser storage."); }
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
        root.status = "Scanning…";
        root.index.clear();
        render();
        let count = 0;
        async function walk(dir, depth = 1) {
            for await (const entry of dir.values()) {
                if (root.removing) return;
                if (entry.kind === "directory") await walk(entry, depth + 1);
                else if (video.test(entry.name)) {
                    indexFile(root.index, entry, depth);
                    count++;
                }
            }
        }
        try {
            const mode = { mode: "read" };
            const permission = await (prompt ? root.handle.requestPermission(mode) : root.handle.queryPermission(mode));
            root.needsAccess = permission !== "granted";
            if (root.needsAccess) root.status = "Waiting for permission";
            else {
                await walk(root.handle);
                root.status = count + (count === 1 ? " video" : " videos");
            }
        } catch {
            root.index.clear();
            root.status = "Couldn’t read this folder. Check access and retry.";
        } finally {
            root.busy = false;
            render();
        }
    }

    async function add() {
        info("");
        try {
            const handle = await window.showDirectoryPicker({ id: "sorotte-media", mode: "read" });
            await restored;
            for (const root of roots) {
                if (root.handle && await handle.isSameEntry(root.handle)) return scan(root);
            }
            lastOrder = Math.max(lastOrder + 1, Date.now());
            const root = { id: crypto.randomUUID(), handle, name: handle.name, index: new Map(),
                order: lastOrder, saving: true, busy: true, status: "Saving…" };
            roots.push(root);
            render();
            try { await savedFolders(store => store.put({ handle, id: root.id, order: root.order }, root.id)); }
            catch { info("This browser can only keep the folder in this tab."); }
            root.saving = false;
            scan(root);
        } catch (error) {
            if (error.name !== "AbortError") info("Couldn’t open that folder. Try adding it for this tab.");
        }
    }

    el("addFolder").hidden = !window.showDirectoryPicker;
    el("addFolder").onclick = add;
    el("sessionFolder").onclick = () => el("directory").click();
    el("directory").onchange = event => {
        const files = event.target.files;
        if (!files.length) return;
        const name = files[0].webkitRelativePath.split("/")[0];
        const index = new Map();
        for (const file of files) indexFile(index, file, file.webkitRelativePath.split("/").length - 1);
        event.target.value = "";
        const count = [...index.values()].reduce((n, items) => n + items.length, 0);
        roots.push({ name, index, status: count + (count === 1 ? " video" : " videos") + " · This tab" });
        render();
    };

    const restored = savedFolders(store => store.getAll()).then(rows => {
        // IndexedDB returns UUID key order. Keep older rows in their previous
        // order and restore new folders by the priority used during setup.
        rows.sort((a, b) => (a.order || 0) - (b.order || 0));
        for (const { id, handle, order = 0 } of rows) {
            lastOrder = Math.max(lastOrder, order);
            if (!handle || roots.some(root => root.id === id)) continue;
            const root = { id, handle, name: handle.name, index: new Map() };
            roots.push(root);
            scan(root);
        }
    }).catch(() => info("Saved folders aren’t available. You can still add a folder for this tab."))
        .finally(() => { restoring = false; render(); });

    return {
        get busy() { return restoring || roots.some(root => root.busy || root.removing); },
        get needsAccess() { return roots.some(root => root.needsAccess); },
        match: target => localMatch(target, roots),
    };
}
