// Procurator console UI: one page, the atlas (in /assets/atlas/), at every
// path. It reads /api/atlas and the stream's `atlas` events, and hands it
// the log model's `message`, `log` and `state` events. The app bar
// holds the connection state and, when the console has login, the account.
"use strict";

const app = { me: null };

const el = (tag, attrs = {}, ...children) => {
  const node = document.createElement(tag);
  for (const [key, value] of Object.entries(attrs)) {
    if (value === undefined || value === null || value === false) continue;
    if (key === "class") node.className = value;
    else if (key.startsWith("on")) node.addEventListener(key.slice(2), value);
    else node.setAttribute(key, value === true ? "" : value);
  }
  for (const child of children.flat()) {
    if (child === null || child === undefined || child === false) continue;
    node.append(child instanceof Node ? child : document.createTextNode(String(child)));
  }
  return node;
};

// ---------- the atlas ----------

function mountAtlas() {
  const view = document.getElementById("view");
  if (window.procuratorAtlas) window.procuratorAtlas.mount(view);
  else window.addEventListener("procurator-atlas-ready", () => window.procuratorAtlas.mount(view), { once: true });
}

// ---------- live stream ----------

function setLive(up) {
  const node = document.getElementById("live");
  node.className = `live ${up ? "on" : "off"}`;
  node.textContent = up ? "live" : "reconnecting…";
}

const stream = new EventSource("/api/stream");
stream.onopen = () => setLive(true);
stream.onerror = () => setLive(false);
window.addEventListener("pagehide", () => stream.close());
stream.addEventListener("atlas", (e) => window.procuratorAtlas?.delta(e.data));
// The log model: platform calls, log lines and the snapshot (sources, workers).
stream.addEventListener("message", (e) => window.procuratorAtlas?.message(e.data));
stream.addEventListener("log", (e) => window.procuratorAtlas?.log(e.data));
stream.addEventListener("state", (e) => window.procuratorAtlas?.model(e.data));

// ---------- login ----------

// Changing requests carry this header, which a cross-site form cannot send.
const MUTATE = { "content-type": "application/json", "x-procurator": "1" };

async function loadMe() {
  try {
    app.me = await (await fetch("/api/me")).json();
  } catch {
    app.me = { login: false, user: null };
  }
  window.procuratorMe = app.me;
  window.dispatchEvent(new Event("procurator-me"));
  renderAccount();
}

function renderAccount() {
  const slot = document.getElementById("account");
  if (!app.me?.login) {
    slot.replaceChildren();
    return;
  }
  if (app.me.user) {
    slot.replaceChildren(
      el("span", { class: "who", title: (app.me.groups ?? []).join(", ") }, app.me.user.name || app.me.user.id),
      el("button", { class: "chipbtn", "data-action": "logout", onclick: logout }, "Log out"));
    return;
  }
  slot.replaceChildren(el("form", {
    class: "login",
    onsubmit: async (event) => {
      event.preventDefault();
      const input = event.target.querySelector("input");
      const response = await fetch("/api/login", { method: "POST", headers: MUTATE, body: JSON.stringify({ token: input.value }) });
      input.value = "";
      if (!response.ok) {
        slot.querySelector(".login-error").textContent = await response.text();
        return;
      }
      await loadMe();
    },
  },
  el("input", { type: "password", placeholder: "Login token", "aria-label": "Login token", autocomplete: "off" }),
  el("button", { class: "chipbtn", type: "submit" }, "Log in"),
  el("span", { class: "login-error" })));
}

async function logout() {
  await fetch("/api/logout", { method: "POST", headers: MUTATE });
  await loadMe();
}

document.documentElement.dataset.theme = "dark";
loadMe();
mountAtlas();
