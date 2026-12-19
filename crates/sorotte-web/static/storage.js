// Folders and Plex have independent lifetimes. Keep the existing folder DB
// and wait for the transaction to commit before reporting a successful save.
function transaction(name, action, signal) {
    return new Promise((resolve, reject) => {
        const request = indexedDB.open("sorotte-" + name, 1);
        request.onupgradeneeded = () => request.result.createObjectStore(name);
        request.onerror = () => reject(request.error);
        request.onsuccess = () => {
            const db = request.result;
            try {
                signal?.throwIfAborted();
                const tx = db.transaction(name, "readwrite");
                const result = action(tx.objectStore(name));
                tx.oncomplete = () => resolve(result.result);
                tx.onabort = () => reject(tx.error);
            } catch (error) { reject(error); }
            finally { db.close(); }
        };
    });
}

export const savedFolders = action => transaction("folders", action);

// Never persist playback URLs, server credentials or the PIN. The key is
// non-extractable but scripts running on this origin can still use it.
export async function savePlex(client, token, signal) {
    const id = crypto.randomUUID();
    const key = await crypto.subtle.generateKey({ name: "AES-GCM", length: 256 }, false, ["encrypt", "decrypt"]);
    const iv = crypto.getRandomValues(new Uint8Array(12));
    const bytes = new TextEncoder().encode(JSON.stringify({ client, token }));
    const encrypted = await crypto.subtle.encrypt({ name: "AES-GCM", iv }, key, bytes);
    await transaction("plex", store => store.put({ id, key, iv, encrypted }, "login"), signal);
    return id;
}

export async function readPlex() {
    const row = await transaction("plex", store => store.get("login"));
    if (!row) return null;
    const bytes = await crypto.subtle.decrypt({ name: "AES-GCM", iv: row.iv }, row.key, row.encrypted);
    const { client, token } = JSON.parse(new TextDecoder().decode(bytes));
    return { id: row.id, machine: row.machine, client, token };
}

// A stale tab cannot write back credentials after sign-out or change the
// selection for a newer sign-in. Both operations run in one transaction.
export function updatePlex(id, machine) {
    return transaction("plex", store => {
        const request = store.get("login");
        request.onsuccess = () => {
            const row = request.result;
            if (!row || (id && row.id !== id)) return;
            if (machine === undefined) store.delete("login");
            else store.put({ ...row, machine }, "login");
        };
        return request;
    });
}
