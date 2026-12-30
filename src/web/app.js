"use strict";
// Player names and log lines come from strangers: only ever use textContent.
const $ = (id) => document.getElementById(id);
const all = (selector, root = document) => [...root.querySelectorAll(selector)];
const STATES = { updating: "Updating", starting: "Starting", running: "Running", stopping: "Saving and stopping", stopped: "Stopped" };
const ROLES = { Admin: "Admin", Whitelisted: "Whitelisted", Unlisted: "No role", Blacklisted: "Banned" };
const NEW_WORLD = "\0new";
let tab = "log";
let logAt = 0;
let state = "";
let timer;
let toastTimer;

function el(tag, text, props = {}) {
  const e = document.createElement(tag);
  if (text !== undefined) e.textContent = text;
  return Object.assign(e, props);
}

function button(text, onclick, className = "") {
  return el("button", text, { onclick, className, type: "button" });
}

async function api(path, body) {
  const options = body === undefined ? {} : {
    method: "POST",
    headers: { "content-type": "application/json", "x-astro": "1" },
    body: JSON.stringify(body),
  };
  const response = await fetch("/api/" + path, options);
  if (response.status === 401) {
    showLogin();
    throw null;
  }
  const data = await response.json().catch(() => ({}));
  if (!response.ok) throw new Error(data.error || "Error " + response.status);
  return data;
}

function toast(text, error = false) {
  clearTimeout(toastTimer);
  $("toast").textContent = text;
  $("toast").className = error ? "error" : "";
  $("toast").hidden = !text;
  toastTimer = setTimeout(() => { $("toast").hidden = true; }, error ? 10000 : 5000);
}

async function attempt(work, done) {
  try {
    await work();
    if (done) toast(done);
    refresh();
    return true;
  } catch (e) {
    if (e) toast(e.message, true);
    return false;
  }
}

// Resolves to true or the typed text, null when cancelled.
function ask({ title, text, yes, danger = false, input = false }) {
  const dialog = $("dialog");
  $("dialog-title").textContent = title;
  $("dialog-text").textContent = text;
  $("dialog-yes").textContent = yes;
  $("dialog-yes").className = danger ? "danger" : "primary";
  $("dialog-input").hidden = !input;
  $("dialog-input").value = "";
  return new Promise((resolve) => {
    let answer = null;
    $("dialog-yes").onclick = () => { answer = input ? $("dialog-input").value.trim() || null : true; dialog.close(); };
    $("dialog-no").onclick = () => dialog.close();
    $("dialog-input").onkeydown = (e) => { if (e.key === "Enter") { e.preventDefault(); $("dialog-yes").click(); } };
    dialog.onclose = () => resolve(answer);
    dialog.showModal();
    (input ? $("dialog-input") : $("dialog-no")).focus();
  });
}

function showLogin() {
  clearTimeout(timer);
  const query = new URLSearchParams(location.search);
  const denied = query.get("denied");
  if (denied && /^\d{17}$/.test(denied)) {
    $("login-message").textContent = `SteamID ${denied} has no access. Add it to WEB_ADMINS in .env and run docker compose up -d again.`;
  } else if (query.has("login")) {
    $("login-message").textContent = "Signing in did not work. Please try again.";
  }
  $("panel").hidden = true;
  $("login").hidden = false;
}

function duration(s) {
  const d = Math.floor(s / 86400), h = Math.floor(s / 3600) % 24, m = Math.floor(s / 60) % 60;
  return d ? `${d} d ${h} h` : h ? `${h} h ${m} min` : m ? `${m} min` : `${s} s`;
}

const size = (b) => b >= 1048576 ? (b / 1048576).toFixed(1) + " MB" : Math.ceil(b / 1024) + " KB";

// "Base$c2026.12.30-21.24.09.savegame" -> "30 Dec 2026, 21:24:09"
function saveDate(name) {
  const m = name.match(/(\d{4})\.(\d\d)\.(\d\d)-(\d\d)\.(\d\d)\.(\d\d)\.savegame$/);
  if (!m) return name;
  const [y, mo, d, h, mi, s] = m.slice(1).map(Number);
  return new Date(y, mo - 1, d, h, mi, s).toLocaleString("en-GB", { dateStyle: "medium", timeStyle: "medium" });
}

async function loadStatus() {
  const s = await api("status");
  const changed = state !== s.state;
  state = s.state;
  $("name").textContent = document.title = s.name || "Astroneer server";
  $("address").textContent = s.address.startsWith(":") ? "" : s.address;
  $("state").textContent = s.state === "running" ? `Running for ${duration(s.seconds)}` : STATES[s.state];
  $("state").className = s.state;
  $("s-players").textContent = s.players ?? "–";
  $("s-ram").textContent = s.ram + " MB";
  $("s-swap").textContent = s.swap + " MB";
  $("s-cpu").textContent = s.cpu.toFixed(1) + "%";
  const on = s.state === "running" || s.state === "starting";
  for (const b of all("[data-action]")) {
    const a = b.dataset.action;
    if (a === "backup" || a === "update") b.disabled = !["running", "stopped"].includes(s.state);
    else b.hidden = a === "start" ? s.state !== "stopped" : !on;
  }
  return changed;
}

async function loadLog() {
  const { last, lines } = await api("log?after=" + logAt);
  if (last < logAt) { // the launcher was restarted
    logAt = 0;
    $("log").textContent = "";
    return loadLog();
  }
  logAt = last;
  if (!lines.length) return;
  const box = $("log");
  const atEnd = box.scrollHeight - box.scrollTop - box.clientHeight < 40;
  box.append(lines.join("\n") + "\n");
  if (atEnd) box.scrollTop = box.scrollHeight;
}

function roleSelect(player) {
  const select = el("select", undefined, { disabled: player.category === "Owner" });
  select.setAttribute("aria-label", "Role of " + player.name);
  if (!(player.category in ROLES)) select.append(el("option", player.category, { value: "" }));
  for (const [value, label] of Object.entries(ROLES)) select.append(el("option", label, { value }));
  select.value = player.category in ROLES ? player.category : "";
  select.onchange = async () => {
    await attempt(() => api("category", { name: player.name, category: select.value }), `${player.name}: ${ROLES[select.value]}`);
    select.blur();
  };
  return select;
}

async function kick(player) {
  if (await ask({ title: `Kick ${player.name}?`, text: "They can join again right away.", yes: "Kick", danger: true })) {
    attempt(() => api("kick", { guid: player.guid }), `${player.name} was kicked`);
  }
}

async function loadPlayers() {
  const list = $("players");
  if (state !== "running") {
    list.replaceChildren(el("li", "Players are shown while the server is running.", { className: "empty" }));
    return;
  }
  // Do not replace a menu that is in use.
  if (list.contains(document.activeElement)) return;
  const players = await api("players");
  players.sort((a, b) => b.online - a.online || a.name.localeCompare(b.name));
  list.replaceChildren(...players.map((p) => {
    const li = el("li"), who = el("div");
    who.append(el("strong", p.name || "(no name)"), el("small", p.online ? "In game" : "Offline"));
    li.append(who, roleSelect(p));
    if (p.online) li.append(button("Kick", () => kick(p)));
    return li;
  }));
  if (!players.length) list.append(el("li", "Nobody has joined yet.", { className: "empty" }));
}

function worldSelect(field) {
  const select = el("select");
  for (const world of field.options) select.append(el("option", world, { value: world }));
  select.append(el("option", "New world…", { value: NEW_WORLD }));
  let last = field.value;
  select.onchange = async () => {
    if (select.value === NEW_WORLD) {
      select.value = last;
      const name = await ask({ title: "New world", text: "It is created at the next start, which then takes about half a minute longer. The current world is kept.", yes: "Use this name", input: true });
      if (name) {
        if (![...select.options].some((o) => o.value === name)) select.prepend(el("option", name, { value: name }));
        select.value = name;
      }
    }
    last = select.value;
  };
  return select;
}

async function loadSettings() {
  const groups = new Map();
  for (const f of await api("settings")) {
    const label = el("label", undefined, { className: f.pending ? "pending" : "" });
    let input;
    if (f.type === "world") {
      input = worldSelect(f);
    } else if (f.type === "bool") {
      input = el("select");
      input.append(el("option", "Yes", { value: "True" }), el("option", "No", { value: "False" }));
    } else {
      input = el("input", undefined, { type: f.type, autocomplete: "off" });
    }
    input.name = f.key;
    input.value = input.dataset.old = f.value;
    input.dataset.immediate = f.immediate;
    label.append(el("span", f.label), input);
    if (!groups.has(f.group)) {
      const set = el("fieldset");
      set.append(el("legend", f.group));
      groups.set(f.group, set);
    }
    groups.get(f.group).append(label);
  }
  $("fields").replaceChildren(...groups.values());
}

const edited = () => all("input, select", $("fields")).filter((i) => i.value !== i.dataset.old);

async function saveSettings() {
  const changes = Object.fromEntries(edited().map((i) => [i.name, i.value]));
  if (Object.keys(changes).length) await api("settings", changes);
  await loadSettings();
}

function schedule({ minutes, hours, days, weeks }) {
  const every = minutes ? `Every ${minutes} minutes while people play` : "Automatic backups are off";
  const keep = [hours && `all for ${hours} hours`, days && `one a day for ${days} days`, weeks && `one a week for ${weeks} weeks`].filter(Boolean);
  return `${every}. Kept: ${keep.join(", then ") || "only the latest of each world"}.`;
}

async function restore(file) {
  const yes = await ask({
    title: `Restore ${file.world}?`,
    text: `The world goes back to ${saveDate(file.name)}. Its current state is backed up first.` +
      (state === "running" ? " The server restarts and players are disconnected." : ""),
    yes: "Restore",
  });
  if (yes) attempt(() => api("action", { action: "restore", name: file.name }), "Restoring the backup");
}

async function removeBackup(file) {
  const yes = await ask({ title: "Delete this backup?", text: `${file.world}, ${saveDate(file.name)}. This cannot be undone.`, yes: "Delete", danger: true });
  if (yes) attempt(() => api("delete-backup", { name: file.name }), "Backup deleted");
}

let shownFiles = "";
async function loadFiles() {
  const files = await api("files");
  // Rebuilding loses the focus, so do it only when something changed.
  const key = JSON.stringify([files, state]);
  if (key === shownFiles && $("backups").children.length) return;
  shownFiles = key;
  $("schedule").textContent = schedule(files);
  for (const kind of ["backups", "saves"]) {
    const items = files[kind].map((f) => {
      const li = el("li"), what = el("div"), buttons = el("div", undefined, { className: "buttons" });
      what.append(el("strong", f.world), el("small", `${saveDate(f.name)}, ${size(f.size)}`));
      if (kind === "backups") {
        const use = button("Restore", () => restore(f));
        use.disabled = !["running", "stopped"].includes(state);
        buttons.append(use);
      }
      buttons.append(el("a", "Download", { className: "button", href: `/files/${kind}/${encodeURIComponent(f.name)}`, download: f.name }));
      if (kind === "backups") buttons.append(button("Delete", () => removeBackup(f)));
      li.append(what, buttons);
      return li;
    });
    $(kind).replaceChildren(...(items.length ? items : [el("li", kind === "backups" ? "No backups yet." : "No worlds yet.", { className: "empty" })]));
  }
}

const LOAD = { log: loadLog, players: loadPlayers, settings: loadSettings, files: loadFiles };

async function refresh() {
  clearTimeout(timer);
  let next = 3000;
  try {
    const changed = await loadStatus();
    $("panel").hidden = false;
    // Never reload the settings over unsaved edits.
    if (tab !== "settings") await LOAD[tab]();
    else if (changed && !edited().length) await loadSettings();
    if (tab === "players") next = 10000;
  } catch (e) {
    if (!e) return; // the login page is showing
    toast("No answer from the server: " + e.message, true);
  }
  clearTimeout(timer);
  timer = setTimeout(refresh, document.hidden ? 30000 : next);
}

for (const b of all("[data-tab]")) {
  b.onclick = () => {
    tab = b.dataset.tab;
    for (const o of all("[data-tab]")) {
      if (o === b) o.setAttribute("aria-current", "page"); else o.removeAttribute("aria-current");
      $("tab-" + o.dataset.tab).hidden = o !== b;
    }
    attempt(LOAD[tab]);
  };
}

const DISCONNECTS = "The world is saved first. Players are disconnected.";
const CONFIRM = {
  stop: { title: "Stop the server?", text: DISCONNECTS, yes: "Stop", danger: true },
  restart: { title: "Restart the server?", text: DISCONNECTS, yes: "Restart" },
  update: { title: "Update the game?", text: "The server restarts even if there is no update. " + DISCONNECTS, yes: "Update" },
};
const DONE = { start: "Starting the server", stop: "Stopping the server", restart: "Restarting the server", update: "Updating the game", backup: "Backing up. The list updates in a few seconds." };
for (const b of all("[data-action]")) {
  b.onclick = async () => {
    const action = b.dataset.action;
    if (!CONFIRM[action] || await ask(CONFIRM[action])) attempt(() => api("action", { action }), DONE[action]);
  };
}

$("command").onsubmit = (e) => {
  e.preventDefault();
  const input = e.target.elements.command;
  if (!input.value.trim()) return;
  attempt(async () => {
    const { reply } = await api("command", { command: input.value });
    let text = reply || "Sent. The game did not reply.";
    try { text = JSON.stringify(JSON.parse(reply), null, 2); } catch { /* not JSON */ }
    $("reply").textContent = text;
    $("reply").hidden = false;
    input.value = "";
  });
};
$("add-player").onsubmit = async (e) => {
  e.preventDefault();
  const { player, category } = e.target.elements;
  const name = player.value.trim();
  if (await attempt(() => api("category", { name, category: category.value }), `${name}: ${ROLES[category.value]}`)) player.value = "";
};
$("settings").onsubmit = (e) => {
  e.preventDefault();
  const restart = edited().some((i) => i.dataset.immediate !== "true");
  attempt(saveSettings, restart ? "Saved. Restart the server to apply the changes." : "Saved.");
};
$("save-restart").onclick = async () => {
  const stopped = state === "stopped";
  if (!stopped && !await ask(CONFIRM.restart)) return;
  attempt(async () => {
    await saveSettings();
    await api("action", { action: stopped ? "start" : "restart" });
  }, stopped ? "Saved. Starting the server." : "Saved. Restarting the server.");
};
$("logout").onclick = async () => {
  await api("logout", {}).catch(() => {});
  history.replaceState(null, "", "/");
  showLogin();
};
document.addEventListener("visibilitychange", () => { if (!document.hidden && !$("panel").hidden) refresh(); });
for (const [value, label] of Object.entries(ROLES)) $("add-player").elements.category.append(el("option", label, { value }));
refresh();
