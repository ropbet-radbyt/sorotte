// Install lobby defaults independently of the player and its dependencies.
// defaultValue leaves even a field typed and cleared during navigation alone.
const el = id => document.getElementById(id);
// Keep a retry on this navigation entry. Consume it before importing
// anything, so another failed attempt captures the latest edits again.
const draft = history.state?.lobbyRetry;
if (draft) history.replaceState(null, "");
let savedName;
try { savedName = localStorage.getItem("sorotte.name"); } catch { /* Ephemeral guest. */ }
el("name").defaultValue = draft?.name ?? (savedName || "Guest" + Math.floor(Math.random() * 9000 + 1000));
el("room").defaultValue = draft?.room ?? new URLSearchParams(location.hash.slice(1)).get("room") ?? "";
if (draft) el("remoteOnly").defaultChecked = draft.remote;
const changed = () => ["name", "room"].some(id => el(id).value !== el(id).defaultValue) ||
    el("remoteOnly").checked !== el("remoteOnly").defaultChecked;
let edited = Boolean(draft) || changed();
const markEdited = () => { edited = true; };
el("join").addEventListener("input", markEdited);

let error;
try {
    const { startLobby } = await import("./app.js");
    error = await startLobby(() => edited || changed());
} catch {
    error = "Sorotte could not load. Check your connection and reload the page.";
}
el("startup").hidden = true;
if (error) {
    el("connect").disabled = true;
    el("joinError").textContent = error;
    el("retryStartup").onclick = () => {
        if (edited || changed()) {
            history.replaceState({ lobbyRetry: {
                name: el("name").value, room: el("room").value, remote: el("remoteOnly").checked,
            } }, "");
        }
        location.reload();
    };
    el("retryStartup").hidden = false;
} else {
    el("join").removeEventListener("input", markEdited);
}
