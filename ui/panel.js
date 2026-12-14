// The panel only lays out what the app sends ("view"); all logic lives in Rust.
// Opened in a plain browser (no Tauri), it shows sample.json, which is how screenshots are made.
const tauri = window.__TAURI__;
const call = (command, args) => (tauri ? tauri.core.invoke(command, args) : Promise.resolve());
const $ = (id) => document.getElementById(id);
const mac = /Mac/.test(navigator.platform);
if (tauri && mac) document.documentElement.classList.add("mac");
if (tauri && /Win/.test(navigator.platform)) document.documentElement.classList.add("win");
const mod = mac ? "⌘" : "Ctrl+";
let view = null;
// The account waiting for "Forget" to be confirmed: page state, not app state.
let confirming = null;
// The other account opened to show all its limits: page state too.
let expanded = null;

function el(tag, className, text) {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (text !== undefined) node.textContent = text;
  return node;
}

function button(className, text, onClick) {
  const node = el("button", className, text);
  node.type = "button";
  node.addEventListener("click", onClick);
  return node;
}

function usageRow(row) {
  const box = el("div", "row");
  const head = el("div", "row-head");
  head.append(el("span", "", row.title), percent(row));
  box.append(head, bar(row));
  if (row.reset) box.append(el("p", "caption", row.reset));
  if (row.projection) box.append(el("p", row.projection.kind, row.projection.text));
  return box;
}

// row.level: "high", "warn" or null, decided by the app.
function percent(row) {
  const high = row.level === "high";
  return el("span", high ? "alert" : "", `${high ? "⚠︎ " : ""}${row.percent}%`);
}

function bar(row) {
  const node = el("div", row.level ? `bar ${row.level}` : "bar");
  node.setAttribute("role", "img");
  node.setAttribute("aria-label", `${row.percent} percent used`);
  const fill = el("div");
  fill.style.width = `${Math.min(Math.max(row.percent, 0), 100)}%`;
  node.append(fill);
  return node;
}

function groupBox(group) {
  const box = el("div", "group");
  const head = el("p", "group-head");
  head.append(el("b", "", group.title), el("span", "", group.reset || ""));
  box.append(head, ...group.rows.map(usageRow));
  if (group.tooEarly) box.append(el("p", "caption", group.tooEarly));
  return box;
}

function otherAccount(other) {
  const open = expanded === other.email;
  const box = el("div", open ? "other open" : "other");
  const head = button("other-head", undefined, () => { expanded = open ? null : other.email; render(view); });
  head.setAttribute("aria-expanded", String(open));
  const top = el("span", "other-top");
  top.append(el("span", "other-email", other.email));
  if (other.mostRoom) top.append(el("span", "tag", "Most room"));
  if (other.percent !== null) top.append(percent(other));
  head.append(top);
  if (other.percent !== null) head.append(bar(other));
  head.append(el("span", other.error ? "caption alert" : "caption", other.caption));
  box.append(head);
  if (open) {
    box.append(...other.groups.map(groupBox));
    box.append(button("primary", `Switch to ${other.email}`, () => { expanded = null; call("switch_account", { email: other.email }); }));
  }
  return box;
}

function accountRow(email) {
  const active = email === view.active;
  const row = el("div", "account-row");
  const item = button("item", email, () => !active && call("switch_account", { email }));
  item.setAttribute("role", "radio");
  item.setAttribute("aria-checked", String(active));
  row.append(item);
  if (!active) {
    const forget = button("icon", "", () => { confirming = email; render(view); });
    forget.append($("dismiss").firstElementChild.cloneNode(true));
    forget.setAttribute("aria-label", `Forget ${email}`);
    row.append(forget);
  }
  if (confirming !== email) return [row];
  const box = el("div", "confirm");
  const actions = el("div");
  actions.append(
    button("", "Cancel", () => { confirming = null; render(view); }),
    button("danger", "Forget", () => { confirming = null; call("forget_account", { email }); }),
  );
  box.append(el("p", "", `Forget ${email}? Its saved login is removed from this computer.`), actions);
  return [row, box];
}

function render(next) {
  view = next;
  if (!view.accounts.includes(confirming)) confirming = null;
  if (!view.others.some((o) => o.email === expanded)) expanded = null;
  $("groups").replaceChildren(...view.groups.map(groupBox));
  $("codex-groups").replaceChildren(...view.codex.groups.map(groupBox));
  $("codex-error").hidden = !view.codex.error;
  $("codex-error").textContent = view.codex.error || "";
  $("others").hidden = view.others.length === 0;
  $("other-list").replaceChildren(...view.others.map(otherAccount));
  $("error").hidden = !view.error;
  $("error").textContent = view.error || "";
  $("notice").hidden = !view.notice;
  $("notice-text").textContent = view.notice || "";
  $("restart").hidden = !view.restartReady;
  $("dismiss").hidden = view.restartReady;
  $("email").hidden = !view.active;
  $("email").textContent = view.active || "";
  $("updated").textContent = [view.version && `v${view.version}`, view.updated].filter(Boolean).join(" · ");
  $("login").checked = view.opensAtLogin;
  $("accounts").hidden = view.accounts.length === 0;
  $("account-list").replaceChildren(...view.accounts.flatMap(accountRow));
  fit();
}

// The window follows the content, so the panel never scrolls.
function fit() {
  const main = document.querySelector("main");
  requestAnimationFrame(() => call("resize_panel", { width: main.offsetWidth, height: main.offsetHeight }));
}

function toggleOptions(open = $("options").hidden) {
  $("options").hidden = !open;
  $("gear").setAttribute("aria-expanded", String(open));
  fit();
}

$("refresh").title = `Refresh (${mod}R)`;
for (const kbd of document.querySelectorAll(".kbd")) kbd.textContent = mod + kbd.dataset.key;
$("refresh").addEventListener("click", () => call("refresh_now"));
$("gear").addEventListener("click", () => toggleOptions());
$("dismiss").addEventListener("click", () => call("dismiss_notice"));
$("quit").addEventListener("click", () => call("quit"));
$("check-updates").addEventListener("click", () => call("check_updates"));
$("restart").addEventListener("click", () => call("restart_now"));
$("login").addEventListener("change", (e) => call("set_open_at_login", { on: e.target.checked }));
$("add").addEventListener("toggle", fit);
$("other-accounts").addEventListener("toggle", fit);
document.addEventListener("keydown", (e) => {
  const held = e.ctrlKey || e.metaKey;
  if (held && e.key === "r") { e.preventDefault(); call("refresh_now"); }
  if (held && e.key === "q") { e.preventDefault(); call("quit"); }
  if (e.key === "Escape") call("hide_panel");
});

if (tauri) {
  tauri.event.listen("view", (e) => render(e.payload));
  call("get_view").then(render);
} else {
  fetch("sample.json").then((r) => r.json()).then((sample) => {
    render(sample);
    // ?options opens the gear section; ?forget also asks to forget the second account (screenshots).
    if (location.search.includes("options")) toggleOptions(true);
    if (location.search.includes("forget")) { confirming = sample.accounts[1]; render(sample); }
    // ?expand opens the other account with the most room.
    if (location.search.includes("expand")) { $("other-accounts").open = true; expanded = sample.others.find((o) => o.mostRoom)?.email; render(sample); }
  });
}
