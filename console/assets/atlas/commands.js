// Operator commands in the inspector (plan T32). Each posts
// /api/commands/<name> with {target, parameters}; the console checks the
// user's group, runs it through the control plane and audits it. Dangerous
// commands confirm by typing the target's name; rolling back previews the
// plan first. A capture downloads as pcap. Typed values and the last
// answer live here, so the inspector's re-render on every map refresh
// keeps them.

// Changing requests carry this header, which a cross-site form cannot send.
const MUTATE = { "content-type": "application/json", "x-procurator": "1" };

const el = (tag, attrs = {}, ...children) => {
  const node = document.createElement(tag);
  for (const [key, value] of Object.entries(attrs)) {
    if (value === undefined || value === null || value === false) continue;
    if (key === "class") node.className = value;
    else if (key === "value") node.value = value;
    else if (key.startsWith("on")) node.addEventListener(key.slice(2), value);
    else node.setAttribute(key, value === true ? "" : value);
  }
  for (const child of children.flat(Infinity)) {
    if (child === null || child === undefined || child === false) continue;
    node.append(child instanceof Node ? child : document.createTextNode(String(child)));
  }
  return node;
};

// fields: [parameter, placeholder, default]
const CATALOGUE = {
  vm: [
    { name: "logs", label: "Logs", fields: [["service", "service (all)"]] },
    { name: "restart-service", label: "Restart service", fields: [["service", "service"]] },
    { name: "pause", label: "Pause" },
    { name: "resume", label: "Resume" },
    { name: "snapshot", label: "Snapshot" },
    { name: "backup", label: "Back up disks" },
    { name: "trace", label: "Trace a request", fields: [["trace_id", "trace id"]], target: "trace" },
    { name: "recreate", label: "Recreate", danger: true },
  ],
  link: [
    { name: "capture", label: "Capture (pcap)", fields: [["seconds", "seconds", "30"]] },
    { name: "throttle", label: "Throttle", fields: [["kbytes", "kB/s", "100"], ["seconds", "seconds", "300"]] },
    { name: "trace", label: "Trace a request", fields: [["trace_id", "trace id"]], target: "trace" },
    { name: "block", label: "Block", fields: [["seconds", "seconds", "300"]], danger: true },
  ],
  machine: [
    { name: "cordon", label: "Cordon" },
    { name: "uncordon", label: "Uncordon" },
    { name: "drain", label: "Drain VMs" },
  ],
  scope: [
    { name: "pause-all", label: "Pause all" },
    { name: "resume-all", label: "Resume all" },
    { name: "rollback", label: "Roll back", fields: [["generation", "generation"]], danger: true, preview: "rollback-plan" },
  ],
};

const drafts = new Map(); // "target|command|field" -> typed value
let answer = null; // {key: "target|command", ok, text}
let confirming = null; // "target|command" awaiting its name
const previewed = new Set(); // "target|generation" whose plan was shown

const draft = (key, fallback = "") => (drafts.has(key) ? drafts.get(key) : fallback);

// Who may act: commands show only to a logged-in user of a command group.
function gate() {
  const me = window.procuratorMe;
  if (!me?.login) return el("p", { class: "ai-hint" }, "Read-only: this console has no login configured.");
  if (!me.user) return el("p", { class: "ai-hint" }, "Log in to run commands.");
  if (!me.commands) return el("p", { class: "ai-hint" }, `${me.user.name || me.user.id} is in no group allowed to run commands.`);
  return null;
}

async function run(command, target, parameters, refresh) {
  const key = `${target.id}|${command.name}`;
  answer = { key, ok: true, text: "running…" };
  refresh();
  let response;
  try {
    response = await fetch(`/api/commands/${command.name}`, {
      method: "POST",
      headers: MUTATE,
      body: JSON.stringify({ target: command.target ?? target.id, parameters }),
    });
  } catch (error) {
    answer = { key, ok: false, text: `failed: ${error}` };
    refresh();
    return false;
  }
  if (response.ok && response.headers.get("content-type")?.includes("pcap")) {
    const name = /filename="([^"]+)"/.exec(response.headers.get("content-disposition") ?? "")?.[1] ?? "capture.pcap";
    const blob = await response.blob();
    const link = el("a", { href: URL.createObjectURL(blob), download: name });
    document.body.append(link);
    link.click();
    link.remove();
    answer = { key, ok: true, text: `ok: ${name} downloaded (${blob.size} bytes)` };
  } else {
    answer = { key, ok: response.ok, text: await response.text() };
  }
  refresh();
  return response.ok;
}

function fieldInputs(command, target) {
  return (command.fields ?? []).map(([field, placeholder, fallback]) => {
    const key = `${target.id}|${command.name}|${field}`;
    if (field === "generation" && target.generations?.length) {
      if (!drafts.has(key)) drafts.set(key, String(target.generations[0]));
      return el("select", {
        "data-field": `${command.name}:${field}`,
        "aria-label": placeholder,
        onchange: (e) => drafts.set(key, e.target.value),
      }, target.generations.map((g) => el("option", { value: String(g), selected: draft(key) === String(g) }, `generation ${g}`)));
    }
    return el("input", {
      "data-field": `${command.name}:${field}`,
      placeholder,
      "aria-label": placeholder,
      value: draft(key, fallback ?? ""),
      oninput: (e) => drafts.set(key, e.target.value),
    });
  });
}

function parametersOf(command, target) {
  const parameters = {};
  for (const [field, , fallback] of command.fields ?? []) {
    parameters[field] = draft(`${target.id}|${command.name}|${field}`, fallback ?? "");
  }
  if (target.peer) parameters.peer = target.peer;
  return parameters;
}

function commandRow(command, target, refresh) {
  const key = `${target.id}|${command.name}`;
  const parameters = () => parametersOf(command, target);
  const pending = confirming === key;
  const previewKey = `${target.id}|${draft(`${target.id}|${command.name}|generation`)}`;
  const needsPreview = command.preview && !previewed.has(previewKey);
  const buttons = [];
  if (command.preview) {
    buttons.push(el("button", {
      class: "chipbtn",
      "data-command": command.preview,
      onclick: async () => {
        const ok = await run({ name: command.preview }, target, parameters(), refresh);
        if (ok) previewed.add(`${target.id}|${draft(`${target.id}|${command.name}|generation`)}`);
        refresh();
      },
    }, "Preview plan"));
  }
  if (!pending) {
    buttons.push(el("button", {
      class: `chipbtn${command.danger ? " danger" : ""}`,
      "data-command": command.name,
      disabled: needsPreview,
      title: needsPreview ? "Preview the plan first" : undefined,
      onclick: () => {
        if (command.danger) {
          confirming = key;
          refresh();
          return;
        }
        run(command, target, parameters(), refresh);
      },
    }, command.label));
  }
  return el("div", { class: "ai-command" },
    fieldInputs(command, target),
    buttons,
    pending ? el("form", {
      class: "ai-confirm",
      onsubmit: (event) => {
        event.preventDefault();
        const typed = event.target.querySelector("input").value;
        confirming = null;
        run(command, target, { ...parameters(), confirm: typed }, refresh);
      },
    },
    el("input", { placeholder: `type ${target.label} to confirm`, "aria-label": "Confirm by name", "data-confirm": command.name, autocomplete: "off" }),
    el("button", { class: "chipbtn danger", type: "submit" }, `${command.label} ${target.label}`),
    el("button", { class: "chipbtn", type: "button", onclick: () => { confirming = null; refresh(); } }, "Cancel")) : null,
    shown(command, target));
}

// The last answer, under the command it came from (a preview shows under its command).
function shown(command, target) {
  const from = [command.name, command.preview].find((name) => name && answer?.key === `${target.id}|${name}`);
  return from ? el("pre", { class: `ai-result${answer.ok ? "" : " bad"}`, "data-answer": from }, answer.text) : null;
}

// The commands for `target`: {kind: vm|link|machine|scope, id, label,
// peer?, generations?}; `refresh` re-renders the inspector.
export function commands(target, refresh) {
  const closed = gate();
  const list = target ? CATALOGUE[target.kind] ?? [] : [];
  return el("section", { class: "ai-section ai-commands" },
    el("h3", {}, "Commands"),
    closed ?? (list.length
      ? [el("p", { class: "ai-hint", "data-commands": "allowed" }, `On ${target.label}. Every attempt is audited.`), list.map((c) => commandRow(c, target, refresh))]
      : el("p", { class: "ai-hint", "data-commands": "allowed" }, "No commands for this target.")));
}

// Paging and runbooks for a team: links only, Procurator doesn't page.
export function teamLinks(atlas, teamName) {
  const team = atlas.directory.teams.find((t) => t.name === teamName || t.id === teamName);
  if (!team) return null;
  const users = new Map(atlas.directory.users.map((u) => [u.id, u]));
  const contact = (value) => {
    const [kind, ...rest] = value.split(":");
    const address = rest.join(":");
    if (kind === "email") return el("a", { href: `mailto:${address}` }, address);
    if (kind === "phone") return el("a", { href: `tel:${address.replace(/[^+0-9]/g, "")}` }, address);
    return `${kind} ${address}`;
  };
  const safe = (url) => /^https?:\/\//.test(url);
  return el("section", { class: "ai-section" },
    el("h3", {}, "Page on-call"),
    team.on_call_now.length
      ? team.on_call_now.map((id) => el("div", { class: "ai-row" },
        el("span", { class: "ai-key" }, users.get(id)?.name ?? id),
        el("span", { class: "ai-value" }, (users.get(id)?.contacts ?? []).map((c) => [contact(c), " "])),
        el("span", { class: "ai-tag src-directory" }, "directory")))
      : el("p", { class: "ai-hint" }, "Nobody is on call."),
    el("h3", {}, "Runbooks"),
    team.runbooks.length
      ? team.runbooks.filter(([, url]) => safe(url)).map(([title, url]) => el("div", {}, el("a", { href: url, target: "_blank", rel: "noopener noreferrer" }, title)))
      : el("p", { class: "ai-hint" }, "No runbooks."));
}
