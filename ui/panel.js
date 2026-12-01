// The panel only lays out what the app sends ("view"); all logic lives in Rust.
// Opened in a plain browser (no Tauri), it shows sample.json, which is how screenshots are made.
const tauri = window.__TAURI__;
const call = (command, args) => (tauri ? tauri.core.invoke(command, args) : Promise.resolve());
const $ = (id) => document.getElementById(id);
if (tauri && /Mac/.test(navigator.platform)) document.documentElement.classList.add("mac");
if (tauri && /Win/.test(navigator.platform)) document.documentElement.classList.add("win");
let view = null;

function el(tag, className, text) {
  const node = document.createElement(tag);
  if (className) node.className = className;
  if (text !== undefined) node.textContent = text;
  return node;
}

function render(next) {
  view = next;
  const rows = $("rows");
  rows.replaceChildren(
    ...view.rows.map((row) => {
      const box = el("div", "row");
      const head = el("div", "row-head");
      head.append(el("span", "", row.title), el("span", "", `${row.percent}%`));
      const bar = el("div", row.percent >= 90 ? "bar high" : row.percent >= 70 ? "bar warn" : "bar");
      bar.setAttribute("role", "img");
      bar.setAttribute("aria-label", `${row.percent} percent used`);
      const fill = el("div");
      fill.style.width = `${Math.min(Math.max(row.percent, 0), 100)}%`;
      bar.append(fill);
      box.append(head, bar);
      if (row.reset) box.append(el("p", "caption", row.reset));
      if (row.projection) box.append(el("p", row.projection.kind, row.projection.text));
      return box;
    }),
  );
  $("error").hidden = !view.error;
  $("error").textContent = view.error || "";
  $("notice").hidden = !view.notice;
  $("notice-text").textContent = view.notice || "";
  $("restart").hidden = !view.restartReady;
  $("email").hidden = !(view.accounts.length > 1 && view.active);
  $("email").textContent = view.active || "";
  $("updated").textContent = [view.version && `v${view.version}`, view.updated && `Updated ${view.updated}`].filter(Boolean).join(" · ");
  $("login").checked = view.opensAtLogin;

  $("accounts").hidden = view.accounts.length === 0;
  $("account-list").replaceChildren(
    ...view.accounts.map((email) => {
      const item = el("button", "item", email);
      item.type = "button";
      item.setAttribute("role", "radio");
      item.setAttribute("aria-checked", String(email === view.active));
      item.addEventListener("click", () => email !== view.active && call("switch_account", { email }));
      return item;
    }),
  );
  const others = view.accounts.filter((email) => email !== view.active);
  $("forget").hidden = others.length === 0;
  $("forget-list").replaceChildren(
    ...others.map((email) => {
      const item = el("button", "item", email);
      item.type = "button";
      item.addEventListener("click", () => call("forget_account", { email }));
      return item;
    }),
  );
  fit();
}

// The window follows the content, so the panel never scrolls. offsetHeight rounds down, and at
// 125% scaling the missing fraction of a pixel is enough for scroll bars, so round up instead.
function fit() {
  requestAnimationFrame(() =>
    call("resize_panel", { height: Math.ceil(document.querySelector("main").getBoundingClientRect().height) }),
  );
}

function toggleOptions(open = $("options").hidden) {
  $("options").hidden = !open;
  $("gear").setAttribute("aria-expanded", String(open));
  fit();
}

$("refresh").addEventListener("click", () => call("refresh_now"));
$("gear").addEventListener("click", () => toggleOptions());
$("quit").addEventListener("click", () => call("quit"));
$("check-updates").addEventListener("click", () => call("check_updates"));
$("restart").addEventListener("click", () => call("restart_now"));
$("login").addEventListener("change", (e) => call("set_open_at_login", { on: e.target.checked }));
$("forget").addEventListener("toggle", fit);
document.addEventListener("keydown", (e) => {
  const mod = e.ctrlKey || e.metaKey;
  if (mod && e.key === "r") { e.preventDefault(); call("refresh_now"); }
  if (mod && e.key === "q") { e.preventDefault(); call("quit"); }
  if (e.key === "Escape") call("hide_panel");
});

if (tauri) {
  tauri.event.listen("view", (e) => render(e.payload));
  call("get_view").then(render);
} else {
  fetch("sample.json").then((r) => r.json()).then((sample) => {
    render(sample);
    // ?options opens the gear section, for the screenshot of the account menu.
    if (location.search.includes("options")) toggleOptions(true);
  });
}
