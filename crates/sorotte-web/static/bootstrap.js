// Install lobby defaults independently of the player and its dependencies.
// defaultValue leaves even a field typed and cleared during navigation alone.
const el = id => document.getElementById(id);
let savedName;
try { savedName = localStorage.getItem("sorotte.name"); } catch { /* Ephemeral guest. */ }
el("name").defaultValue = savedName || "Guest" + Math.floor(Math.random() * 9000 + 1000);
el("room").defaultValue = new URLSearchParams(location.hash.slice(1)).get("room") || "";
const changed = () => ["name", "room"].some(id => el(id).value !== el(id).defaultValue) ||
    el("remoteOnly").checked !== el("remoteOnly").defaultChecked;
let edited = changed();
const markEdited = () => { edited = true; };
el("join").addEventListener("input", markEdited);

let error;
try {
    const { startLobby } = await import("./app.js");
    error = await startLobby(() => edited || changed());
} catch {
    error = "Sorotte could not load. Check your connection and reload the page.";
}
el("join").removeEventListener("input", markEdited);
el("startup").hidden = true;
if (error) {
    el("connect").disabled = true;
    el("joinError").textContent = error;
    el("retryStartup").onclick = () => location.reload();
    el("retryStartup").hidden = false;
}
