// The window. Everything it shows was decided by narsil itself (src/desktop.rs):
// rows arrive ready to draw, and this file draws them and reports what the
// user did. It keeps no conversation of its own.

const { invoke } = window.__TAURI__.core;
const { listen } = window.__TAURI__.event;

const $ = (id) => document.getElementById(id);
const el = (tag, cls, text) => {
  const node = document.createElement(tag);
  if (cls) node.className = cls;
  if (text !== undefined) node.textContent = text;
  return node;
};

// What is kept from one opening of the window to the next. A window that may
// keep nothing still works: it only forgets.
const kept = {
  get(key, otherwise) {
    try {
      const v = localStorage.getItem(`narsil.${key}`);
      return v === null ? otherwise : JSON.parse(v);
    } catch {
      return otherwise;
    }
  },
  set(key, value) {
    try {
      localStorage.setItem(`narsil.${key}`, JSON.stringify(value));
    } catch {
      // Nothing to do about it.
    }
  },
};

const rows = new Map();
let current = null;
let running = false;
let cwd = "";
let mac = false;

// ---- themes -------------------------------------------------------------------

const PAINTS = ["bg", "text", "soft", "accent", "good", "bad", "busy", "on-accent"];
let themes = [];
// The theme that is kept, as against one only being tried on.
let themeKept = "system";

// The theme that is on: putting the same one on again would have the whole page
// restyled for nothing, and the super bar asks at every move of its light.
let worn = null;

// Put a theme on. The system's own sets nothing, and the stylesheet's light and dark show.
function wear(theme) {
  const root = document.documentElement;
  const wanted = theme && theme.colors && theme.colors.bg ? JSON.stringify([theme.name, theme.colors]) : "";
  if (wanted === worn) return;
  worn = wanted;
  for (const p of PAINTS) root.style.removeProperty(`--${p}`);
  if (!theme || !theme.colors || !theme.colors.bg) {
    delete root.dataset.theme;
    root.style.colorScheme = "";
    return;
  }
  root.dataset.theme = theme.name;
  root.style.colorScheme = theme.light ? "light" : "dark";
  for (const [p, colour] of Object.entries(theme.colors)) root.style.setProperty(`--${p}`, colour);
}

const themeNamed = (name) => themes.find((t) => t.name === name);
const tryOn = (name) => wear(themeNamed(name));

function keepTheme(name) {
  themeKept = name;
  tryOn(name);
  // Remembered whole, so the next opening wears it before narsil has said a word.
  kept.set("theme", themeNamed(name) || null);
}

wear(kept.get("theme", null));

// ---- copying --------------------------------------------------------------------

async function copyText(text) {
  try {
    await navigator.clipboard.writeText(text);
    return true;
  } catch {
    // Where the page may not write to the clipboard itself, a selection can be copied.
    const box = el("textarea");
    box.value = text;
    box.style.cssText = "position:fixed;opacity:0;pointer-events:none";
    document.body.appendChild(box);
    box.select();
    let done = false;
    try {
      done = document.execCommand("copy");
    } catch {
      done = false;
    }
    box.remove();
    return done;
  }
}

// Copy, and let the button that was pressed say so.
async function copyFrom(button, text) {
  const was = button.dataset.label || button.textContent;
  button.dataset.label = was;
  const done = await copyText(text);
  button.textContent = done ? "Copied" : "Could not copy";
  button.classList.toggle("did", done);
  setTimeout(() => {
    button.textContent = was;
    button.classList.remove("did");
  }, 1300);
}

function copier(label, text, cls) {
  const button = el("button", cls || "", label);
  button.type = "button";
  button.onclick = (e) => {
    e.preventDefault();
    e.stopPropagation();
    copyFrom(button, typeof text === "function" ? text() : text);
  };
  return button;
}

// ---- the conversation ------------------------------------------------------

const MARK = /\[image: [^\]\n]+\]/g;

function draw(row) {
  const { key, kind, body } = row;
  let node = rows.get(key);
  const fresh = !node;
  if (fresh) {
    node = el("div");
    rows.set(key, node);
    $("rows").appendChild(node);
  }
  node.dataset.text = body.text || "";
  if (kind === "assistant") {
    node.className = "row prose";
    node.innerHTML = body.html;
    for (const pre of node.querySelectorAll("pre")) {
      const code = pre.querySelector("code");
      pre.appendChild(copier("Copy", () => (code || pre).textContent.replace(/\n$/, ""), "copy"));
    }
    const acts = el("div", "say-acts");
    acts.appendChild(copier("Copy", body.text));
    node.appendChild(acts);
  } else if (kind === "tool") {
    const open = !fresh && node.querySelector("details")?.open;
    const state = body.running ? "running" : body.is_error ? "failed" : body.output != null ? "done" : "";
    node.className = `row tool ${state}`;
    const details = el("details");
    details.open = !!open;
    const summary = el("summary");
    summary.appendChild(el("span", "mark"));
    const what = el("span", "what");
    what.appendChild(el("b", "", body.name));
    what.appendChild(document.createTextNode(body.summary || ""));
    summary.appendChild(what);
    details.appendChild(summary);
    if (body.agents?.length) {
      const agents = el("div", "agents");
      for (const a of body.agents) agents.appendChild(el("div", "", `${a.name} · ${a.state} · ${a.task}`));
      details.appendChild(agents);
    }
    if (body.output) {
      details.appendChild(copier("Copy", body.output, "copy-out"));
      details.appendChild(el("pre", "", body.output));
    }
    node.replaceChildren(details);
  } else if (kind === "user") {
    node.className = "row user";
    const images = body.images || [];
    // The marks are how the images travel; what is shown is the images.
    const text = images.length ? body.text.replace(MARK, "").trim() : body.text;
    node.replaceChildren(document.createTextNode(text));
    if (images.length) {
      const thumbs = el("div", "thumbs");
      node.appendChild(thumbs);
      for (const path of images) {
        invoke("thumb", { path }).then(
          (image) => {
            const img = el("img");
            img.src = image.url;
            img.title = image.shown;
            thumbs.appendChild(img);
          },
          () => thumbs.appendChild(el("span", "", `[image: ${path}]`)),
        );
      }
    }
    const acts = el("div", "say-acts");
    acts.appendChild(copier("Copy", body.text));
    const retry = el("button", "", "Retry");
    retry.type = "button";
    retry.onclick = (e) => {
      e.preventDefault();
      e.stopPropagation();
      // The marks stay in: a retry of a prompt with an image sends the image too.
      call("resend", { text: body.text }).then((r) => {
        if (r?.flash) trouble(r.flash, true);
      });
    };
    acts.appendChild(retry);
    node.appendChild(acts);
  } else {
    node.className = `row ${kind}`;
    node.textContent = body.text;
  }
}

// The number of the last patch drawn, and the latest patches of news: a conversation
// that arrives whole after news of it has is drawn, and the news after it drawn again.
let drawn = 0;
let wholeDrawn = 0;
let recent = [];
let resyncing = false;

// The whole conversation, asked for again: for a page that was told things out of their order.
function resync() {
  if (resyncing) return;
  resyncing = true;
  invoke("resync").then(
    (p) => {
      resyncing = false;
      patch(p);
    },
    () => (resyncing = false),
  );
}

// Patches reach the page by two roads (the answer to what it asked, and news pushed
// to it) and can cross on the way.
function patch(p) {
  const of = (q) => q.session?.id || null;
  if (p.whole) {
    // The whole of a conversation is drawn whenever it comes, and what was told of it since
    // after it; unless a later whole has been drawn already, which an earlier one never replaces.
    if (p.seq < wholeDrawn) return;
    wholeDrawn = p.seq;
    recent = recent.filter((q) => q.seq > p.seq && of(q) === of(p));
    drawPatch(p);
    drawn = p.seq;
    for (const q of recent) {
      drawPatch(q);
      drawn = q.seq;
    }
    return;
  }
  // Older news after newer would put the page back.
  if (p.seq < drawn) return resync();
  recent.push(p);
  if (recent.length > 80) recent.shift();
  // News of a conversation the page is not yet showing waits for that conversation.
  if (of(p) !== current) return resync();
  drawPatch(p);
  drawn = p.seq;
}

// Whether the reader is at the foot of the conversation, and so is kept there as it
// grows: by what is said, by a picture arriving, by the page being made narrower.
let atFoot = true;
$("talk").addEventListener("scroll", () => {
  const talk = $("talk");
  atFoot = talk.scrollHeight - talk.scrollTop - talk.clientHeight < 60;
});
new ResizeObserver(() => {
  if (atFoot) $("talk").scrollTop = $("talk").scrollHeight;
}).observe($("rows"));

function drawPatch(p) {
  const talk = $("talk");
  // Stay at the foot of the page only if the reader was already there.
  const pinned = p.whole || atFoot;
  if (p.whole) {
    rows.clear();
    $("rows").replaceChildren();
  }
  for (const row of p.rows) draw(row);

  $("stream").innerHTML = p.stream || "";
  $("thinking").textContent = p.thinking || "";
  $("thinking").hidden = !p.thinking || !!p.stream;
  $("live").hidden = !p.stream && !p.thinking;

  running = p.run_state === "running";
  document.body.classList.toggle("running", running);
  current = p.session?.id || null;
  $("title").textContent = p.session?.title || "New session";
  $("place").textContent = p.session?.place || "";
  const meta = [];
  if (running) meta.push(`<span class="state"><span class="dot"></span>working</span>`);
  $("meta").innerHTML = meta.join("");
  if (p.context) $("meta").appendChild(el("span", "", `${p.context} context`));
  if (p.session?.model) {
    // The model is a click from the choosing of another.
    const model = el("span", "model", p.session.model);
    model.title = "Change the model";
    model.setAttribute("role", "button");
    model.tabIndex = 0;
    model.onclick = () => run("/model");
    model.onkeydown = (e) => e.key === "Enter" && run("/model");
    $("meta").appendChild(model);
  }
  $("empty").hidden = rows.size > 0 || !!p.stream || !!current;
  asks(p.approvals || []);
  mark();
  tabSeen();
  go();
  if (pinned) {
    talk.scrollTop = talk.scrollHeight;
    atFoot = true;
  }
}

let asked_for = "";

function asks(list) {
  const box = $("asks");
  // Drawn again only when they are other asks: a button made anew under the pointer loses its click.
  const now = JSON.stringify(list);
  if (now === asked_for) return;
  asked_for = now;
  box.replaceChildren();
  for (const a of list) {
    const ask = el("div", "ask");
    const what = el("div", "what");
    const who = a.asked_by ? `${a.asked_by} asks` : a.agent ? `${a.agent} wants to run ${a.tool}` : `Allow ${a.tool}?`;
    what.appendChild(el("b", "", who));
    what.appendChild(el("span", "", a.summary));
    ask.appendChild(what);
    for (const [label, decision, cls] of [["Deny", "deny", ""], ["Always", "always", ""], ["Allow", "allow", "yes"]]) {
      const button = el("button", cls, label);
      button.type = "button";
      button.onclick = () => call("approve", { id: a.id, decision });
      ask.appendChild(button);
    }
    box.appendChild(ask);
  }
}

// ---- the sidebar ------------------------------------------------------------

let listed = [];
// What is looked for among the sessions: the ones whose conversations say it
// (`said`) come a moment after the ones named by it, and `pick` is the row the
// arrows have reached.
const finding = { said: [], pick: 0, timer: null };

function sessions(list) {
  listed = list;
  drawSessions();
  drawTabs();
}

// A session in the sidebar. `said` is where its conversation says what was looked for.
function sessionItem(s, said) {
  const item = el("button", "session");
  item.type = "button";
  item.dataset.id = s.id;
  item.title = `${s.title}\n${s.place}`;
  const name = el("div", "name");
  if (s.running) name.appendChild(el("span", "dot"));
  name.appendChild(el("span", "", s.title));
  const phones = phonesIn(s.id);
  if (phones.length) name.appendChild(phoneMark(phones));
  const sub = el("div", "sub");
  sub.appendChild(el("span", "", s.model));
  sub.appendChild(el("span", "age", s.age));
  item.append(name, sub);
  if (said) item.appendChild(el("div", "said", said.said));
  // Deleting is a click away, and asked about before it is done.
  const x = el("span", "x", "×");
  x.title = "Delete this session…";
  x.setAttribute("role", "button");
  x.setAttribute("aria-label", `Delete ${s.title}`);
  x.onclick = (e) => {
    e.stopPropagation();
    run(`//delete ${s.id}`);
  };
  item.appendChild(x);
  const go = () => (said ? openAt(s.id, said.message) : open(s.id));
  item.onclick = (e) => (e.ctrlKey || e.metaKey ? openInTab(s.id) : go());
  item.onauxclick = (e) => {
    if (e.button === 1) openInTab(s.id);
  };
  item.onkeydown = (e) => {
    if (e.key === "Delete" || (e.key === "Backspace" && (e.metaKey || e.ctrlKey))) {
      e.preventDefault();
      run(`//delete ${s.id}`);
    }
  };
  item.oncontextmenu = (e) => {
    e.preventDefault();
    const tab = tabs.length > 1 ? tabs.indexOf(s.id) : -1;
    menu(e, [
      { label: "Open", run: go },
      tab >= 0 ? { label: "Close its tab", run: () => closeTab(tab) } : { label: "Open in a new tab", run: () => openInTab(s.id) },
      { label: "Copy its id", run: () => copyText(s.id).then((done) => trouble(done ? `Copied ${s.id}` : "Could not copy", done)) },
      null,
      { label: "Delete…", danger: true, run: () => run(`//delete ${s.id}`) },
      { label: "Delete all sessions…", danger: true, run: () => run("//deleteall") },
    ]);
  };
  return item;
}

function drawSessions() {
  const nav = $("sessions");
  // Deleting them all is offered over the list, while there are any to delete.
  $("clear").hidden = listed.length === 0;
  const words = $("session-find").value.toLowerCase().split(/\s+/).filter(Boolean);
  const named = listed.filter((s) => {
    const has = `${s.title} ${s.place} ${s.model} ${s.id}`.toLowerCase();
    return words.every((w) => has.includes(w));
  });
  const parts = [];
  let folder = null;
  // Sessions come latest first; a heading each time the directory changes keeps
  // the ones for one piece of work together without reordering them.
  for (const s of named) {
    if (s.place !== folder) {
      folder = s.place;
      parts.push(el("div", "group", s.folder || s.place));
    }
    // One that is named by the words may say them too: its row then goes to where.
    parts.push(sessionItem(s, words.length ? finding.said.find((f) => f.id === s.id) : null));
  }
  const said = words.length ? finding.said.filter((s) => !named.some((n) => n.id === s.id)) : [];
  if (said.length) {
    parts.push(el("div", "group", "In the conversation"));
    for (const s of said) parts.push(sessionItem(s, s));
  }
  if (!parts.length && words.length) parts.push(el("div", "none", "No session has that."));
  nav.replaceChildren(...parts);
  finding.pick = Math.min(finding.pick, Math.max(0, nav.querySelectorAll(".session").length - 1));
  mark();
}

// Open a session at the message that said what was looked for.
async function openAt(id, message) {
  await open(id);
  const key = await invoke("row_of", { message }).catch(() => null);
  if (key != null && rows.has(key)) goRow(key);
}

$("session-find").addEventListener("input", () => {
  finding.said = [];
  finding.pick = 0;
  drawSessions();
  clearTimeout(finding.timer);
  const query = $("session-find").value.trim();
  if (query.length < 2) return;
  finding.timer = setTimeout(async () => {
    const said = await invoke("sessions_find", { query }).catch(() => []);
    if ($("session-find").value.trim() !== query) return;
    finding.said = said;
    drawSessions();
  }, 220);
});
$("session-find").addEventListener("keydown", (e) => {
  const found = [...$("sessions").querySelectorAll(".session")];
  if (e.key === "ArrowDown" || e.key === "ArrowUp") {
    e.preventDefault();
    finding.pick = Math.max(0, Math.min(found.length - 1, finding.pick + (e.key === "ArrowDown" ? 1 : -1)));
    mark();
  } else if (e.key === "Enter") {
    e.preventDefault();
    found[finding.pick]?.click();
  } else if (e.key === "Escape") {
    e.preventDefault();
    e.stopPropagation();
    if ($("session-find").value) {
      $("session-find").value = "";
      $("session-find").dispatchEvent(new Event("input"));
    } else $("input").focus();
  }
});
$("session-find").addEventListener("focus", () => mark());
$("session-find").addEventListener("blur", () => mark());

function mark() {
  const looking = document.activeElement === $("session-find");
  [...document.querySelectorAll(".session")].forEach((item, i) => {
    item.classList.toggle("on", item.dataset.id === current);
    // Open in a tab: said here while the sidebar stands in for the tabs.
    item.classList.toggle("open", tabs.length > 1 && tabs.includes(item.dataset.id));
    item.classList.toggle("picked", looking && i === finding.pick);
    if (looking && i === finding.pick) item.scrollIntoView({ block: "nearest" });
  });
}

// ---- asking, and a menu where the pointer is -----------------------------------

let asked = null;

// Ask before what cannot be taken back. The answer is the promise's: true only
// for the button that says to go on. Esc, or a click outside, is no.
function ask(a) {
  if (asked) asked(false);
  $("ask-title").textContent = a.title;
  $("ask-text").textContent = a.text || "";
  $("ask-no").textContent = a.no || "Cancel";
  $("ask-yes").textContent = a.yes || "OK";
  $("ask-yes").classList.toggle("danger", !!a.danger);
  const was = document.activeElement;
  $("ask").hidden = false;
  // What does harm is not what Enter does without being reached for.
  (a.danger ? $("ask-no") : $("ask-yes")).focus();
  return new Promise((answer) => {
    asked = (yes) => {
      asked = null;
      $("ask").hidden = true;
      if (was?.isConnected) was.focus();
      else $("input").focus();
      answer(yes);
    };
  });
}

$("ask-yes").onclick = () => asked?.(true);
$("ask-no").onclick = () => asked?.(false);
$("ask").addEventListener("mousedown", (e) => {
  if (e.target === $("ask")) asked?.(false);
});
// The keys are the question's while it is asked.
document.addEventListener(
  "keydown",
  (e) => {
    if (!asked) return;
    if (e.key === "Escape") asked(false);
    else if (e.key === "Tab" || e.key === "ArrowLeft" || e.key === "ArrowRight") (document.activeElement === $("ask-yes") ? $("ask-no") : $("ask-yes")).focus();
    else if (e.key === "Enter" || e.key === " ") (document.activeElement === $("ask-yes") ? $("ask-yes") : $("ask-no")).click();
    e.preventDefault();
    e.stopPropagation();
  },
  true,
);

// A menu of things to do to what was right-clicked. An item that is null is a line between.
function menu(e, items) {
  const box = $("menu");
  box.replaceChildren(
    ...items.map((it) => {
      if (!it) return el("hr");
      // A row that only says something.
      if (it.note) return el("div", `note${it.warn ? " warn" : ""}`, it.note);
      const item = el("button", it.danger ? "danger" : "", it.label);
      item.type = "button";
      item.setAttribute("role", "menuitem");
      item.onclick = () => {
        unmenu();
        it.run();
      };
      return item;
    }),
  );
  box.hidden = false;
  // Where the pointer is, and wholly in the window.
  box.style.left = `${Math.max(4, Math.min(e.clientX, window.innerWidth - box.offsetWidth - 6))}px`;
  box.style.top = `${Math.max(4, Math.min(e.clientY, window.innerHeight - box.offsetHeight - 6))}px`;
  box.querySelector("button")?.focus();
}

function unmenu() {
  if ($("menu").hidden) return false;
  $("menu").hidden = true;
  return true;
}

document.addEventListener("mousedown", (e) => !e.target.closest?.("#menu") && unmenu(), true);
window.addEventListener("blur", unmenu);
$("menu").addEventListener("keydown", (e) => {
  const items = [...$("menu").querySelectorAll("button")];
  const at = items.indexOf(document.activeElement);
  if (e.key === "ArrowDown" || e.key === "ArrowUp") {
    e.preventDefault();
    items[(at + (e.key === "ArrowDown" ? 1 : -1) + items.length) % items.length]?.focus();
  } else if (e.key === "Escape") {
    e.preventDefault();
    unmenu();
    $("input").focus();
  }
  // The keys are the menu's while it is open: Enter and the space bar press the item.
  e.stopPropagation();
});

// ---- tabs ------------------------------------------------------------------------
//
// The sessions this window has open side by side. One is in front and is the
// conversation shown; the others go on working where they are, and their tabs
// say so. A tab that holds null is a session not begun yet.

let tabs = kept.get("tabs", []).filter((id) => typeof id === "string");
let tabAt = 0;
// While the window has asked for another session and not yet been given it,
// news of the one it is leaving is not news of the tab in front.
let switching = false;

// Whether the sessions are down the side: neither slid away nor left out of a narrow window.
function sideIs() {
  return !document.body.classList.contains("noside") && getComputedStyle($("side")).display !== "none";
}

// Slide the sessions away, or back.
function setSide(shown) {
  kept.set("side", shown);
  document.body.classList.toggle("noside", !shown);
  $("side-toggle").title = `${shown ? "Hide" : "Show"} the sessions (${mac ? "⌘" : "Ctrl+"}B)`;
  $("side-toggle").setAttribute("aria-pressed", String(shown));
  drawTabs();
}

$("side-toggle").onclick = () => setSide(document.body.classList.contains("noside"));
window.matchMedia("(max-width: 720px)").addEventListener("change", () => drawTabs());

function drawTabs() {
  const strip = $("tabs");
  // The sidebar lists every session, the open ones marked: the tabs would say it
  // twice. They are for when it is slid away.
  strip.hidden = tabs.length < 2 || sideIs();
  strip.replaceChildren();
  mark();
  if (strip.hidden) return;
  tabs.forEach((id, i) => {
    const s = listed.find((s) => s.id === id);
    const tab = el("div", `tab${i === tabAt ? " on" : ""}`);
    tab.dataset.id = id || "";
    if (s?.running) tab.appendChild(el("span", "dot"));
    const name = !id ? "New session" : s ? s.title : id === current ? $("title").textContent : "…";
    tab.appendChild(el("span", "name", name));
    const phones = phonesIn(id);
    if (phones.length) tab.appendChild(phoneMark(phones));
    tab.title = `${name}${i < 9 ? `  ·  ${mac ? "⌘" : "Ctrl+"}${i + 1}` : ""}`;
    const x = el("button", "x", "×");
    x.type = "button";
    x.title = "Close the tab; the session stays";
    x.onclick = (e) => {
      e.stopPropagation();
      closeTab(i);
    };
    tab.appendChild(x);
    tab.onclick = () => goTab(i);
    tab.onauxclick = (e) => {
      if (e.button === 1) closeTab(i);
    };
    strip.appendChild(tab);
  });
  const plus = el("button", "plus", "+");
  plus.type = "button";
  plus.title = `A new tab (${mac ? "⌘" : "Ctrl+"}T)`;
  plus.onclick = newTab;
  strip.appendChild(plus);
}

// The conversation shown is the tab in front: one of the tabs if it is among
// them, and otherwise where the tab in front has now gone.
let tabs_drawn = "";

function tabSeen() {
  if (switching) return;
  const at = current ? tabs.indexOf(current) : -1;
  if (tabs.length === 0) {
    tabs = [current];
    tabAt = 0;
  } else if (at >= 0) {
    tabAt = at;
  } else {
    tabAt = Math.min(tabAt, tabs.length - 1);
    tabs[tabAt] = current;
  }
  // Told of with every word of a reply, and drawn only when there is something new to draw.
  const now = JSON.stringify([tabs, tabAt, $("title").textContent]);
  if (now === tabs_drawn) return;
  tabs_drawn = now;
  kept.set("tabs", tabs);
  drawTabs();
}

function goTab(i) {
  if (i < 0 || i >= tabs.length || i === tabAt) return;
  tabAt = i;
  drawTabs();
  if (tabs[i]) open(tabs[i]);
  else fresh();
}

function newTab() {
  tabs.push(null);
  tabAt = tabs.length - 1;
  fresh();
}

function openInTab(id) {
  if (!tabs.includes(id)) {
    tabs.push(id);
    tabAt = tabs.length - 1;
  }
  open(id);
}

function closeTab(i) {
  if (tabs.length < 2) return;
  tabs.splice(i, 1);
  if (i < tabAt) {
    tabAt -= 1;
  } else if (i === tabAt) {
    tabAt = Math.min(tabAt, tabs.length - 1);
    if (tabs[tabAt]) open(tabs[tabAt]);
    else fresh();
  }
  kept.set("tabs", tabs);
  drawTabs();
}

async function refresh() {
  const list = await call("sessions");
  if (list) sessions(list);
}

// ---- the vault ----------------------------------------------------------------
//
// The notes of the Obsidian vault, under the sessions: found by a few letters of
// their names as they are typed, and by the words in them a moment after. A
// click opens the note in a sheet, to be read.

let vault = { at: "", notes: [], hits: [], pick: 0 };
let vaultTimer;
const VAULT_SHOWN = 200;

function vaultOpen(open) {
  kept.set("vault", open);
  $("vault").classList.toggle("open", open);
  $("vault-head").setAttribute("aria-expanded", open);
}

function noteRow(path, line) {
  const row = el("button", "vnote");
  row.type = "button";
  const cut = path.lastIndexOf("/");
  const name = el("div", "name");
  name.appendChild(el("span", "", path.slice(cut + 1).replace(/\.md$/, "")));
  row.appendChild(name);
  const sub = line || (cut > 0 ? path.slice(0, cut) : "");
  if (sub) row.appendChild(el("div", "sub", sub));
  row.title = path;
  row.dataset.path = path;
  row.onclick = () => run(`//note ${vault.at}/${path}`);
  return row;
}

function drawVault() {
  const list = $("vault-list");
  const words = $("vault-find").value.toLowerCase().split(/\s+/).filter(Boolean);
  const named = vault.notes.filter((path) => {
    const has = path.toLowerCase();
    return words.every((w) => has.includes(w));
  });
  const parts = named.slice(0, VAULT_SHOWN).map((path) => noteRow(path));
  if (named.length > VAULT_SHOWN) parts.push(el("div", "none", `${named.length - VAULT_SHOWN} more: type a few letters of a name`));
  const inText = vault.hits.filter((hit) => !named.includes(hit.path));
  if (words.length && inText.length) {
    parts.push(el("div", "group", "In the text"));
    for (const hit of inText) parts.push(noteRow(hit.path, hit.lines.map((l) => l.text.trim()).join(" · ")));
  }
  if (!parts.length) parts.push(el("div", "none", words.length ? "No note has that." : "There are no notes in it yet."));
  list.replaceChildren(...parts);
  $("vault-count").textContent = words.length ? `${named.length} of ${vault.notes.length}` : String(vault.notes.length);
  vault.pick = 0;
  lightNote();
}

function lightNote() {
  const rows = [...$("vault-list").querySelectorAll(".vnote")];
  rows.forEach((row, i) => row.classList.toggle("on", i === vault.pick && document.activeElement === $("vault-find")));
  rows[vault.pick]?.scrollIntoView({ block: "nearest" });
}

async function readVault() {
  const found = await invoke("vault_notes").catch(() => null);
  const pane = $("vault");
  if (!found?.set) {
    pane.hidden = true;
    return;
  }
  pane.hidden = false;
  pane.classList.toggle("away", !found.there);
  $("vault-head").title = found.there ? found.root : `${found.root} is out of reach`;
  vault.at = found.at || "";
  vault.notes = found.notes || [];
  if (!found.there) {
    $("vault-count").textContent = "out of reach";
    // Why, a way to look again and where it is set are in /vault.
    const why = el("button", "why", "Why, and its settings");
    why.type = "button";
    why.onclick = () => run("/vault");
    $("vault-list").replaceChildren(el("div", "none", "The vault cannot be reached just now."), why);
    return;
  }
  drawVault();
}

$("vault-head").onclick = () => vaultOpen(!$("vault").classList.contains("open"));
$("vault-find").addEventListener("input", () => {
  vault.hits = [];
  drawVault();
  clearTimeout(vaultTimer);
  const query = $("vault-find").value.trim();
  if (query.length < 2) return;
  vaultTimer = setTimeout(async () => {
    const hits = await invoke("vault_find", { query }).catch(() => []);
    if ($("vault-find").value.trim() !== query) return;
    vault.hits = hits;
    const pick = vault.pick;
    drawVault();
    vault.pick = pick;
    lightNote();
  }, 220);
});
$("vault-find").addEventListener("keydown", (e) => {
  const rows = [...$("vault-list").querySelectorAll(".vnote")];
  if (e.key === "ArrowDown" || e.key === "ArrowUp") {
    e.preventDefault();
    vault.pick = Math.max(0, Math.min(rows.length - 1, vault.pick + (e.key === "ArrowDown" ? 1 : -1)));
    lightNote();
  } else if (e.key === "Enter") {
    e.preventDefault();
    rows[vault.pick]?.click();
  } else if (e.key === "Escape") {
    e.preventDefault();
    e.stopPropagation();
    if ($("vault-find").value) {
      $("vault-find").value = "";
      $("vault-find").dispatchEvent(new Event("input"));
    } else $("input").focus();
  }
});
$("vault-find").addEventListener("focus", lightNote);
$("vault-find").addEventListener("blur", lightNote);
vaultOpen(kept.get("vault", true));
// Notes come and go while the window is open: looked for again when it is come back to.
window.addEventListener("focus", readVault);

// ---- the side panel ------------------------------------------------------------

// Shown when there is something in it, unless the user has said otherwise.
let panelWanted = kept.get("panel", "auto");
let panelTimer;

const WORK_MARKS = { done: "✓", dropped: "–", in_progress: "●", blocked: "⊘" };

function plainButton(label, does) {
  const button = el("button", "plain", label);
  button.type = "button";
  button.onclick = does;
  return button;
}

function drawPanel(p) {
  const has = !!p.goal || p.work.length > 0 || p.agents.length > 0 || !!p.parent;
  const shown = panelWanted === "shown" || (panelWanted === "auto" && has);
  $("panel").hidden = !shown;
  document.body.classList.toggle("paneled", shown);
  const body = $("panel-body");
  const parts = [];
  if (p.parent) {
    const back = el("section");
    back.appendChild(plainButton("← Back to the session that spawned this", () => run("/back")));
    parts.push(back);
  }
  if (p.goal) {
    const section = el("section");
    section.appendChild(el("h3", "", "Goal"));
    const card = el("div", "goal-card");
    card.append(el("span", `pill ${p.goal.status}`, `${p.goal.status} · ${p.goal.turns} turns`), el("p", "", p.goal.objective));
    if (p.goal.note) card.appendChild(el("p", "note", p.goal.note));
    const acts = el("div", "acts");
    if (p.goal.status === "active") acts.appendChild(plainButton("Pause", () => run(`//goal pause ${p.goal.id}`)));
    if (["paused", "blocked", "limited"].includes(p.goal.status)) acts.appendChild(plainButton("Resume", () => run(`//goal resume ${p.goal.id}`)));
    if (!["completed", "cancelled"].includes(p.goal.status)) {
      acts.appendChild(plainButton("Budget", () => run("/budget")));
      const cancel = plainButton("Cancel", () => run(`//goal cancel ${p.goal.id}`, true));
      cancel.classList.add("danger");
      cancel.title = "Stop working on this goal for good";
      acts.appendChild(cancel);
    }
    card.appendChild(acts);
    section.appendChild(card);
    parts.push(section);
  }
  const work = el("section");
  const head = el("h3", "", "Work");
  if (p.work.length) head.appendChild(el("span", "", `${p.work.filter((i) => i.closed).length} of ${p.work.length} done`));
  work.appendChild(head);
  // The work is this session's; the rest of the directory's is a click away, and said to be there.
  if (p.elsewhere > 0 || p.scope === "here") {
    const scope = el("div", "scope");
    for (const [all, label] of [[false, "This session"], [true, p.scope === "session" ? `This directory · ${p.elsewhere} more` : "This directory"]]) {
      const pill = el("button", (p.scope === "here") === all ? "on" : "", label);
      pill.type = "button";
      pill.title = all ? "Everything planned in this directory, by any session" : "What this session and its subagents planned or worked on";
      pill.onclick = () => {
        workAll = all;
        kept.set("workAll", all);
        readPanel();
      };
      scope.appendChild(pill);
    }
    work.appendChild(scope);
  }
  const ids = new Set(p.work.map((i) => i.id));
  const under = (parent, depth) => {
    for (const i of p.work.filter((w) => (parent ? w.parent === parent : !w.parent || !ids.has(w.parent)))) {
      const row = el("div", `wi ${i.status} ${i.kind}`);
      row.style.paddingLeft = `${4 + depth * 14}px`;
      row.dataset.id = i.id;
      const words = el("span", "", i.title);
      if (i.agent && !i.closed) words.appendChild(el("span", "who", `  ${i.agent}`));
      row.append(el("span", "st", i.kind === "question" && !i.closed ? "?" : WORK_MARKS[i.status] || "○"), words);
      // A click goes to where this conversation last touched it; touched only in
      // another session, it opens that one beside this.
      const where = i.at != null ? "Click to go to it in the conversation" : i.owner ? "Worked on in another session: click to open it in a tab" : "";
      row.title = [i.detail, where].filter(Boolean).join("\n\n");
      if (where) {
        row.classList.add("can");
        row.tabIndex = 0;
        row.appendChild(el("span", "to", i.at != null ? "↩" : "↗"));
        const go = () => (i.at != null ? goRow(i.at) : openInTab(i.owner));
        row.onclick = go;
        row.onkeydown = (e) => e.key === "Enter" && go();
      }
      work.appendChild(row);
      if (depth < 6) under(i.id, depth + 1);
    }
  };
  under(null, 0);
  if (!p.work.length) work.appendChild(el("div", "none", p.scope === "session" ? "Nothing planned in this session yet." : "Nothing planned in this directory yet."));
  parts.push(work);
  if (p.agents.length) {
    const section = el("section");
    section.appendChild(el("h3", "", "Subagents"));
    for (const a of p.agents) {
      const agent = el("button", `ag ${a.state}`);
      agent.type = "button";
      const name = el("b");
      name.append(el("i"), document.createTextNode(`${a.name} · ${a.state}`));
      agent.append(name, el("span", "", a.activity || a.work || a.task));
      agent.appendChild(el("small", "", `${a.calls} call${a.calls === 1 ? "" : "s"} · ${a.tokens} tokens`));
      agent.title = `${a.task}\n\nClick to open its conversation`;
      agent.onclick = () => run(`//open ${a.id}`);
      section.appendChild(agent);
    }
    parts.push(section);
  }
  body.replaceChildren(...parts);
}

// Bring a row of the conversation into view and light it for a moment.
function goRow(key) {
  const node = rows.get(key);
  if (!node) {
    trouble("That part of the conversation is no longer on the page.");
    return;
  }
  node.scrollIntoView({ block: "center", behavior: "smooth" });
  node.classList.remove("found");
  // Read, so that lighting it a second time starts the light again.
  void node.offsetWidth;
  node.classList.add("found");
  setTimeout(() => node.classList.remove("found"), 2200);
}

// Read the panel again, once whatever is changing has settled.
// Whose work the panel lists: this session's own, or all of its directory's.
let workAll = kept.get("workAll", false);

function readPanel() {
  clearTimeout(panelTimer);
  panelTimer = setTimeout(() => invoke("panel", { all: workAll }).then(drawPanel, () => {}), 120);
}

function togglePanel() {
  panelWanted = $("panel").hidden ? "shown" : "hidden";
  kept.set("panel", panelWanted);
  readPanel();
}

$("panel-toggle").onclick = togglePanel;
listen("narsil:panel", readPanel);

// ---- what the user does ------------------------------------------------------

let troubleTimer;

// A line said over the foot of the window: something that went wrong, or
// (`said`) something that was done.
// `said` is a word in passing and not something gone wrong; `ms` is how long it stays.
function trouble(text, said, ms) {
  const box = $("trouble");
  box.textContent = text;
  box.classList.toggle("said", !!said);
  // Over the message box, however tall what is in it has made it.
  box.style.bottom = `${$("composer").parentElement.clientHeight - $("composer").offsetTop + 8}px`;
  box.hidden = false;
  clearTimeout(troubleTimer);
  troubleTimer = setTimeout(() => (box.hidden = true), ms || (said ? 3200 : 7000));
}

async function call(name, args) {
  try {
    return await invoke(name, args);
  } catch (e) {
    trouble(String(e));
    return null;
  }
}

async function open(id) {
  switching = true;
  const talk = await call("open_session", { id });
  switching = false;
  if (talk) patch(talk);
  else tabSeen();
  readPanel();
  $("input").focus();
}

async function fresh() {
  switching = true;
  const talk = await call("new_session");
  switching = false;
  if (talk) patch(talk);
  readPanel();
  $("where").textContent = cwd;
  $("input").focus();
}

function go() {
  const nothing = !$("input").value.trim() && chips.length === 0;
  $("go").disabled = !running && nothing;
  $("go").title = running && nothing ? "Stop (Esc)" : "Send (Enter)";
}

function grow() {
  const input = $("input");
  input.style.height = "auto";
  input.style.height = `${input.scrollHeight}px`;
  go();
  superBar();
}

function setInput(text) {
  const input = $("input");
  input.value = text;
  input.focus();
  input.setSelectionRange(text.length, text.length);
  grow();
}

// ---- what is brought to the message: pastes, images, files ------------------------

// What waits above the message to go with it.
let chips = [];

const ANSI = /\x1b\[[0-9;?]*[ -/]*[@-~]|\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)|\x1b[@-Z\\-_]/g;

// A paste as it should be read: no colour codes, no carriage returns, no trailing
// blanks, and none of the indent every line of it shares.
function tidy(text) {
  let lines = text.replace(ANSI, "").replace(/\r\n?/g, "\n").split("\n").map((l) => l.replace(/\s+$/, ""));
  while (lines.length && !lines[0]) lines.shift();
  while (lines.length && !lines[lines.length - 1]) lines.pop();
  const indents = lines.filter(Boolean).map((l) => l.match(/^[ \t]*/)[0].length);
  const shared = indents.length ? Math.min(...indents) : 0;
  if (shared) lines = lines.map((l) => l.slice(shared));
  return lines.join("\n");
}

const PROMPT = /^(?:\$|❯|➜|%|#|>|\[[^\]]+\][$#]|[\w.-]+@[\w.-]+[: ][^$#%]*[$#%])\s+\S/;

// Whether a paste came out of a terminal: it carried colour codes, or it has
// prompts in it, or it is drawn with the lines boxes are made of.
function fromTerminal(raw, clean) {
  ANSI.lastIndex = 0;
  if (ANSI.test(raw)) return true;
  const lines = clean.split("\n");
  if (lines.some((l) => PROMPT.test(l))) return true;
  return /[│┃─━┌┐└┘├┤╭╮╰╯]/.test(clean);
}

const isBig = (text) => text.split("\n").length >= 5 || text.length > 600;

function addChip(chip) {
  chips.push(chip);
  drawChips();
  $("input").focus();
}

function chipText(c) {
  if (c.kind !== "text") return "";
  return c.terminal ? `\`\`\`\n${c.text}\n\`\`\`` : c.text;
}

function drawChips() {
  const tray = $("chips");
  tray.hidden = chips.length === 0;
  tray.replaceChildren(
    ...chips.map((c) => {
      const chip = el("div", `chip ${c.kind}${c.terminal ? " terminal" : ""}`);
      if (c.kind === "image") {
        const img = el("img");
        img.src = c.url;
        chip.appendChild(img);
        const words = el("div", "words");
        words.append(el("b", "", "Image"), el("span", "", c.shown.split("/").pop()));
        chip.appendChild(words);
        chip.title = c.shown;
      } else if (c.kind === "file") {
        chip.appendChild(el("span", "icon", c.dir ? "dir" : "file"));
        const words = el("div", "words");
        words.append(el("b", "", c.shown.split("/").pop() || c.shown), el("span", "", c.shown));
        chip.appendChild(words);
        chip.title = c.shown;
      } else {
        const lines = c.text.split("\n");
        chip.appendChild(el("span", "icon", c.terminal ? ">_" : "¶"));
        const words = el("div", "words");
        const size = lines.length > 1 ? `${lines.length} lines` : `${c.text.length} characters`;
        words.append(el("b", "", `${c.terminal ? "Terminal" : "Pasted"} · ${size}`), el("span", "", lines.find((l) => l.trim()) || ""));
        chip.appendChild(words);
        chip.title = `${lines.slice(0, 14).join("\n")}${lines.length > 14 ? "\n…" : ""}\n\nClick to put it in the message as text.`;
        // A click unfolds it into the message, to be edited there.
        chip.onclick = () => {
          chips = chips.filter((other) => other !== c);
          drawChips();
          const input = $("input");
          setInput(`${input.value}${input.value && !input.value.endsWith("\n") ? "\n" : ""}${chipText(c)}\n`);
        };
      }
      const x = el("button", "x", "×");
      x.type = "button";
      x.title = "Leave it out";
      x.onclick = (e) => {
        e.stopPropagation();
        chips = chips.filter((other) => other !== c);
        drawChips();
        $("input").focus();
      };
      chip.appendChild(x);
      return chip;
    }),
  );
  grow();
}

async function bring(found) {
  for (const f of found || []) {
    if (f.error) trouble(f.error);
    else if (f.image) addChip({ kind: "image", path: f.path, shown: f.shown, url: f.url });
    else addChip({ kind: "file", path: f.path, shown: f.shown, dir: f.dir });
  }
}

$("input").addEventListener("paste", async (e) => {
  const data = e.clipboardData;
  if (!data) return;
  const pictures = [...data.files].filter((f) => f.type.startsWith("image/"));
  if (pictures.length) {
    e.preventDefault();
    for (const picture of pictures) {
      const image = await call("keep_image", new Uint8Array(await picture.arrayBuffer()));
      if (image) addChip({ kind: "image", path: image.path, shown: image.shown, url: image.url });
    }
    return;
  }
  const raw = data.getData("text/plain");
  if (!raw) {
    // Nothing the page was given: the clipboard may hold an image all the same.
    e.preventDefault();
    try {
      const image = await invoke("clipboard_image");
      addChip({ kind: "image", path: image.path, shown: image.shown, url: image.url });
    } catch (err) {
      trouble(String(err));
    }
    return;
  }
  const clean = tidy(raw);
  const terminal = fromTerminal(raw, clean);
  if (isBig(clean) || (terminal && clean.includes("\n"))) {
    e.preventDefault();
    addChip({ kind: "text", text: clean, terminal });
  } else if (clean !== raw) {
    e.preventDefault();
    document.execCommand("insertText", false, clean);
  }
});

listen("tauri://drag-enter", () => ($("drop").hidden = false));
listen("tauri://drag-leave", () => ($("drop").hidden = true));
listen("tauri://drag-drop", async (event) => {
  $("drop").hidden = true;
  bring(await call("adopt", { paths: event.payload.paths || [] }));
});

// ---- commands, and the sheets they open ----------------------------------------

let commands = [];
let sections = [];

// Sessions that were deleted are in no tab any more. The tab in front, if it was one
// of theirs, gives way to the one beside it; `true` says the window has gone there.
function gone(ids) {
  const lost = new Set([].concat(ids));
  if (!tabs.some((id) => lost.has(id))) return false;
  const front = tabs[tabAt];
  const left = tabs.filter((id) => !lost.has(id));
  if (!lost.has(front)) {
    tabs = left;
    tabAt = left.indexOf(front);
  } else if (left.length) {
    tabAt = Math.min(tabAt, left.length - 1);
    tabs = left;
  } else {
    // The only tab there is: it is left for the new session the window turns to.
    tabs = [front];
    tabAt = 0;
  }
  kept.set("tabs", tabs);
  drawTabs();
  if (!lost.has(front) || tabs[tabAt] === front) return false;
  if (tabs[tabAt]) open(tabs[tabAt]);
  else fresh();
  return true;
}

// What a command, or a click in a sheet, came to. `quiet`: it was asked for
// from beside the conversation, and no sheet is wanted for an answer.
function took(r, cmd, quiet) {
  if (!r) return;
  // Something that cannot be taken back: done only once it is said to be meant.
  if (r.ask) {
    ask(r.ask).then((yes) => yes && run(r.ask.run, quiet));
    return;
  }
  if (quiet && r.sheet) r = { ...r, sheet: null };
  if (r.gone && gone(r.gone)) r = { ...r, talk: null };
  if (r.talk) patch(r.talk);
  if (r.theme) keepTheme(r.theme);
  if (r.panel) togglePanel();
  // /setup: the page of the first opening, over everything.
  if (r.setup) welcome(r.setup);
  if (r.close) shut();
  if (r.sheet) show(r.sheet, cmd);
  if (r.offered) offer(r.offered);
  if (r.reread && sheetAgain && !$("veil").hidden) run(sheetAgain);
  // The vault's settings may have changed: the notes under the sessions follow.
  if (r.sheet?.id === "vault") readVault();
  if (r.flash) trouble(r.flash, true);
  if (r.insert !== undefined) {
    shut();
    setInput(r.insert);
  }
  // Something for the message as it stands: put after what is there.
  if (r.add !== undefined) {
    const was = $("input").value;
    setInput(`${was}${was && !/\s$/.test(was) ? " " : ""}${r.add}`);
    if (!$("veil").hidden) trouble(`In the message: ${r.add.trim()}`, true);
  }
  if (r.voice !== undefined) document.body.classList.toggle("recording", r.voice);
  // Where the next session will work, when there is none yet to have been moved.
  if (r.cwd) {
    cwd = r.cwd;
    $("where").textContent = cwd;
  }
  if (r.step) traceStep(r.step);
  if (r.sessions || r.talk) refresh();
  if (r.talk || quiet) readPanel();
  // The list a session was deleted from is read again, less that one.
  if (r.gone && sheetId === "sessions" && !$("veil").hidden) call("command", { text: "/sessions" }).then((again) => took(again, "/sessions"));
}

// The commands there are to run: narsil's own and the packs', which come and go.
function offer(o) {
  commands = o.commands;
  sections = o.sections;
}

// A pack is being added or updated: its sheet is read again as it goes on, and
// with the sheet closed what matters is said in a line.
let packsTimer = null;
listen("narsil:packs", (event) => {
  const { word, good, offered } = event.payload;
  if (offered) offer(offered);
  if ($("veil").hidden || sheetId !== "packs-job") {
    if (word) trouble(word, good);
    return;
  }
  clearTimeout(packsTimer);
  packsTimer = setTimeout(() => sheetId === "packs-job" && run("//pack job"), 60);
});

async function run(text, quiet) {
  const name = text.split(/\s/)[0];
  if (commands.some((c) => c.name === name)) {
    kept.set("recent", [name, ...kept.get("recent", []).filter((n) => n !== name)].slice(0, 6));
  }
  const r = await call("command", { text });
  took(r, text, quiet);
  return r;
}

// One setting, changed where it stands: a switch for what is on or off, a
// field for the rest. What is typed is kept when the field is left or Enter is
// pressed, and what narsil will not have is said and the field put back.
// `via` is the command that keeps it, when the sheet has one of its own: its
// answer may be the sheet again, as the change left it.
function setting(s, via) {
  const row = el("div", "setting filtered");
  const words = el("div", "words");
  const name = el("div", "name");
  name.append(el("i", "dot"), el("b", "", s.name));
  words.appendChild(name);
  const help = [s.help, s.at_start ? "Read when narsil starts." : ""].filter(Boolean).join(" ");
  if (help) words.appendChild(el("div", "sub", help));
  const field = s.kind === "switch" ? el("button", "switch") : el("input");
  field.dataset.name = s.name;
  const reset = el("button", "reset", "Default");
  reset.type = "button";
  const paint = () => {
    row.classList.toggle("changed", !!s.changed);
    reset.hidden = !s.changed || s.default == null;
    reset.title = `As narsil comes: ${s.default === "" ? "empty" : s.default}`;
    if (s.kind === "switch") field.setAttribute("aria-checked", s.value);
    else field.value = field.dataset.was = s.value;
  };
  const keep = async (text) => {
    const asked = text === null ? { path: s.path } : { path: s.path, text };
    const from = sheetId;
    const r = await call("command", { text: `${via || "//set"} ${JSON.stringify(asked)}` });
    if (r?.setting) Object.assign(s, r.setting);
    paint();
    if (!r) return;
    // The sheet as the change left it, unless it was closed meanwhile or another
    // field is part typed, which drawing it again would lose.
    const at = document.activeElement;
    const typing = at?.tagName === "INPUT" && !!at.closest("#sheet-body") && at.value !== at.dataset.was;
    if (!r.sheet || typing || sheetId !== from || $("veil").hidden) return took({ flash: r.flash, theme: r.theme });
    const name = at?.dataset?.name;
    took(r);
    // The keys stay where they were: on the next field, when Tab left this one.
    if (name) [...$("sheet-body").querySelectorAll("[data-name]")].find((f) => f.dataset.name === name)?.focus();
  };
  if (s.kind === "switch") {
    field.type = "button";
    field.setAttribute("role", "switch");
    field.onclick = () => keep(s.value === "true" ? "false" : "true");
  } else {
    field.type = "text";
    field.spellcheck = false;
    if (s.kind === "number") field.inputMode = "decimal";
    field.placeholder = s.kind === "list" ? "one, two" : s.kind === "table" ? "{ NAME = \"value\" }" : "";
    field.onchange = () => field.value !== s.value && keep(field.value);
    field.onkeydown = (e) => {
      if (e.key === "Enter") field.blur();
      else if (e.key === "Escape") {
        // Leave it as it was; the sheet stays.
        e.stopPropagation();
        field.value = s.value;
        field.blur();
      }
    };
  }
  reset.onclick = () => keep(null);
  row.append(words, reset, field);
  paint();
  return row;
}

function block(b) {
  const box = el("div", `block ${b.type}${b.mono ? " mono" : ""}`);
  if (b.title) box.appendChild(el("h3", "", b.title));
  if (b.type === "figures") {
    const grid = el("div", "figures");
    for (const f of b.items) {
      const figure = el("div", `figure ${f.tone || ""}`);
      figure.append(el("span", "", f.label), el("b", "", f.value));
      if (f.sub) figure.appendChild(el("small", "", f.sub));
      grid.appendChild(figure);
    }
    box.appendChild(grid);
  } else if (b.type === "bars") {
    for (const r of b.rows) {
      const row = el("div", "bar-row");
      const track = el("div", "track");
      const fill = el("div", "fill");
      fill.style.width = `${Math.round(r.part * 100)}%`;
      track.appendChild(fill);
      row.append(el("span", "label", r.label), track, el("span", "value", r.value));
      box.appendChild(row);
    }
  } else if (b.type === "table") {
    const table = el("table");
    const head = el("tr");
    // Figures are set to the right; in a table that says it has words too, a column of words is not.
    const cellsOf = (r) => (Array.isArray(r) ? r : r.cells);
    const words = b.columns.map((_, i) => !!b.words && b.rows.some((r) => !/^[-+\d.,%\s]*$/.test(cellsOf(r)[i] ?? "")));
    b.columns.forEach((c, i) => head.appendChild(el("th", words[i] ? "word" : "", c)));
    table.appendChild(head);
    for (const r of b.rows) {
      // A row is its cells, or its cells with how it stands and what it opens.
      const cells = Array.isArray(r) ? r : r.cells;
      const more = r.more?.length ? el("tr", "more") : null;
      const tr = el("tr", `filtered${r.run || more ? " can" : ""}`);
      cells.forEach((cell, i) => {
        const td = el("td", words[i] ? "word" : "", cell);
        if (i === 0 && r.status) td.prepend(el("span", `stat ${r.status}`));
        if (i === 0 && r.part != null) {
          td.classList.add("shared");
          td.style.setProperty("--part", `${Math.max(1, Math.round(r.part * 100))}%`);
        }
        tr.appendChild(td);
      });
      const unfold = () => {
        more.hidden = !more.hidden;
        tr.classList.toggle("open", !more.hidden);
      };
      if (more) {
        // What a row unfolds to: a line each, beneath it.
        const td = el("td");
        td.colSpan = cells.length;
        for (const line of r.more) td.appendChild(el("div", "", line));
        if (r.run) {
          const go = el("button", "plain", "Open it in the trace");
          go.type = "button";
          go.onclick = () => run(r.run);
          td.appendChild(go);
        }
        more.appendChild(td);
        more.hidden = true;
        const twist = el("span", "twist", "›");
        tr.firstChild.prepend(twist);
      }
      if (r.run || more) {
        tr.tabIndex = 0;
        const go = () => !window.getSelection()?.toString() && (more ? unfold() : run(r.run));
        tr.onclick = go;
        tr.onkeydown = (e) => e.key === "Enter" && go();
      }
      table.appendChild(tr);
      if (more) table.appendChild(more);
    }
    box.appendChild(table);
  } else if (b.type === "settings") {
    for (const s of b.items) box.appendChild(setting(s, b.via));
  } else if (b.type === "swatches") {
    const grid = el("div", "swatch-grid");
    for (const it of b.items) {
      const c = it.colors || {};
      const card = el("button", `swatch filtered${it.on ? " on" : ""}`);
      card.type = "button";
      const paint = el("div", "paint");
      if (c.bg) {
        paint.style.background = c.bg;
        paint.style.color = c.text;
        paint.appendChild(el("span", "", "Aa"));
        for (const p of ["accent", "good", "busy", "bad"]) {
          const dot = el("i");
          dot.style.background = c[p];
          paint.appendChild(dot);
        }
      } else {
        // The system's own: half its light, half its dark.
        paint.style.background = "linear-gradient(105deg, #ffffff 50%, #1c1c1e 50%)";
        paint.style.color = "#8a8a8e";
        paint.appendChild(el("span", "", "Aa"));
      }
      card.append(paint, el("div", "name", it.title), el("div", "about", it.sub));
      card.onmouseenter = () => tryOn(it.theme);
      card.onfocus = () => tryOn(it.theme);
      card.onclick = () => run(it.run);
      grid.appendChild(card);
    }
    grid.onmouseleave = () => tryOn(themeKept);
    box.appendChild(grid);
  } else if (b.type === "list") {
    const items = el("div", "items");
    for (const it of b.items) {
      const can = it.run || it.insert || it.add;
      const item = el("div", `item filtered${can ? " can" : ""}${it.bad ? " bad" : ""}`);
      item.appendChild(el("span", "tick", it.bad ? "!" : it.on ? "✓" : ""));
      const words = el("div", "words");
      const name = el("div", "name");
      name.appendChild(el("b", "", it.title));
      if (it.badge) name.appendChild(el("span", "badge", it.badge));
      words.appendChild(name);
      if (it.sub) words.appendChild(el("div", "sub", it.sub));
      item.appendChild(words);
      if (it.actions?.length) {
        const acts = el("div", "acts");
        for (const a of it.actions) {
          const button = el("button", a.danger ? "danger" : "", a.label);
          button.type = "button";
          button.onclick = (e) => {
            e.stopPropagation();
            if (a.add !== undefined) took({ add: a.add });
            else run(a.run);
          };
          acts.appendChild(button);
        }
        item.appendChild(acts);
      }
      if (can) {
        item.onclick = () => {
          // Text being selected in a row is not a click on it.
          if (window.getSelection()?.toString()) return;
          if (it.run) run(it.run);
          else if (it.add !== undefined) took({ add: it.add });
          else took({ insert: it.insert });
        };
      }
      items.appendChild(item);
    }
    box.appendChild(items);
  } else if (b.type === "image") {
    const img = el("img", "shown");
    img.src = b.url;
    box.appendChild(img);
  } else if (b.type === "meter") {
    // One bar shared out among its parts, and each part named under it.
    const track = el("div", "meter-track");
    const legend = el("div", "meter-legend");
    b.parts.forEach((part, i) => {
      const seg = el("i", `seg s${i % 6}`);
      seg.style.width = `${part.part * 100}%`;
      seg.title = `${part.label}: ${part.value}`;
      track.appendChild(seg);
      const key = el("div", "key");
      key.append(el("i", `seg s${i % 6}`), el("span", "", part.label), el("b", "", part.value), el("small", "", `${Math.round(part.part * 100)}%`));
      legend.appendChild(key);
    });
    box.append(track, legend);
    if (b.caption) box.appendChild(el("p", "caption", b.caption));
  } else if (b.type === "fold") {
    const details = el("details");
    details.open = !!b.open;
    details.appendChild(el("summary", "", b.title));
    box.replaceChildren(details);
    details.append(...b.blocks.map(block));
  } else if (b.type === "prose") {
    const prose = el("div", "prose");
    prose.innerHTML = b.html;
    box.appendChild(prose);
  } else if (b.type === "acts") {
    const acts = el("div", "acts row-acts");
    for (const a of b.items) {
      const button = el("button", a.danger ? "danger" : "", a.label);
      button.type = "button";
      button.onclick = () => (a.add !== undefined ? took({ add: a.add }) : run(a.run));
      acts.appendChild(button);
    }
    box.appendChild(acts);
  } else if (b.type === "form") {
    // A few fields sent together, by their names, after the command `run`.
    const form = el("form");
    const inputs = b.fields.map((f) => {
      const label = el("label", "", f.label);
      const input = el("input");
      input.type = "text";
      input.name = f.name;
      input.spellcheck = false;
      input.autocapitalize = "off";
      input.setAttribute("autocorrect", "off");
      input.placeholder = f.placeholder;
      input.value = f.value;
      label.appendChild(input);
      form.appendChild(label);
      return input;
    });
    const go = el("button", "plain", b.label);
    go.type = "submit";
    const need = inputs.find((i) => i.name === b.need);
    const ready = () => (go.disabled = !!need && !need.value.trim());
    form.oninput = ready;
    ready();
    form.onsubmit = (e) => {
      e.preventDefault();
      if (!go.disabled) run(`${b.run} ${JSON.stringify(Object.fromEntries(inputs.map((i) => [i.name, i.value])))}`);
    };
    form.appendChild(go);
    box.appendChild(form);
    if (b.caption) box.appendChild(el("p", "caption", b.caption));
  } else if (b.type === "question") {
    // Something asked by what the sheet shows: it stays in sight while that is read.
    box.appendChild(el("p", "", b.text));
    for (const a of b.items) {
      const button = el("button", `plain${a.yes ? " yes" : ""}`, a.label);
      button.type = "button";
      button.onclick = () => run(a.run);
      box.appendChild(button);
    }
  } else if (b.type === "command") {
    // A command to run somewhere else: whole, in sight, and copied at a click anywhere on it.
    const line = el("div", "torun");
    const words = el("code", "", b.command);
    const copy = copier("Copy", b.command);
    copy.classList.add("yes");
    line.append(el("span", "prompt", "$"), words, copy);
    line.title = "Click to copy";
    line.onclick = (e) => e.target !== copy && copy.click();
    box.appendChild(line);
  } else if (b.type === "working") {
    box.append(el("i", "dot"), el("p", "", b.text));
  } else if (b.type === "trace") {
    box.appendChild(traceBlock(b));
  } else {
    if (b.quiet) box.classList.add("quiet");
    if (b.mono && b.text) {
      // Long lines are folded to the width of the sheet, or left to run on and be scrolled along.
      const tools = el("div", "text-tools");
      const wrap = el("button", "toggle", "Wrap lines");
      wrap.type = "button";
      const paint = () => {
        const on = kept.get("wrap", true);
        box.classList.toggle("wrap", on);
        wrap.setAttribute("aria-pressed", on);
        wrap.title = on ? "Long lines are folded to fit: click to let them run on" : "Long lines run on: click to fold them to fit";
      };
      wrap.onclick = () => {
        kept.set("wrap", !kept.get("wrap", true));
        paint();
      };
      paint();
      tools.append(wrap, copier("Copy", b.text));
      box.appendChild(tools);
    }
    box.appendChild(el("p", "", b.text));
  }
  return box;
}

// ---- the trace ------------------------------------------------------------------
//
// What the session did, a step a row, and beside them everything about the step
// chosen. Rows are chosen with a click or the arrows, runs fold at their arrow,
// and a step is shown where it is in the conversation with a double click or Enter.

const TRACE_MARKS = { done: "✓", failed: "✗", running: "●" };
// What is chosen, folded and filtered stays while the sheet is read again.
let traceAt = { chosen: null, folded: new Set(), failed: false, timer: null };

function traceBlock(b) {
  const was = document.querySelector(".trace-list");
  const top = was ? was.scrollTop : null;
  // Read again as a session works, it is left as the reader had it: the step open and
  // where it was scrolled to, and the keys still walking the list.
  const before = $("trace-detail");
  const [walking, beforeTop] = [!!was && document.activeElement === was, before ? before.scrollTop : 0];
  if (b.chosen != null) {
    traceAt.chosen = b.chosen;
    traceAt.failed = false;
    traceAt.folded.clear();
  }
  const byId = new Map(b.rows.map((r) => [r.id, r]));
  if (!byId.has(traceAt.chosen)) traceAt.chosen = b.rows.length ? b.rows[b.rows.length - 1].id : null;

  const root = el("div", "trace");
  const tools = el("div", "trace-tools");
  const all = el("button", "toggle", "Everything");
  const failed = el("button", "toggle", `What failed · ${b.failed}`);
  const foldAll = el("button", "plain", "Fold all");
  const unfoldAll = el("button", "plain", "Unfold all");
  for (const button of [all, failed, foldAll, unfoldAll]) button.type = "button";
  failed.disabled = b.failed === 0;
  const keys = el("span", "keys");
  keys.append(el("kbd", "", "↑↓"), document.createTextNode(" move  "), el("kbd", "", "←→"), document.createTextNode(" fold  "), el("kbd", "", "Enter"), document.createTextNode(" show in the conversation"));
  tools.append(all, failed, foldAll, unfoldAll, keys);

  const panes = el("div", "trace-panes");
  const list = el("div", "trace-list");
  list.tabIndex = 0;
  const detail = el("div", "trace-detail");
  if (before) {
    detail.dataset.shown = before.dataset.shown || "";
    detail.append(...before.childNodes);
    before.removeAttribute("id");
  }
  detail.id = "trace-detail";
  panes.append(list, detail);
  root.append(tools, panes);

  // The rows in view: none under a folded run, and with `failed`, only what failed.
  const shown = () => {
    const out = [];
    let under = null;
    for (const r of b.rows) {
      if (under != null && r.depth > under) continue;
      under = null;
      if (traceAt.failed && !r.failed) continue;
      out.push(r);
      if (r.foldable && traceAt.folded.has(r.id)) under = r.depth;
    }
    return out;
  };

  const ask = (id) => {
    const cols = Math.max(40, Math.floor((detail.clientWidth - 30) / 7.25));
    call("command", { text: `//tracestep ${JSON.stringify({ id, width: cols })}` }).then(took);
  };

  const choose = (id, quietly) => {
    traceAt.chosen = id;
    for (const node of list.children) node.classList.toggle("on", Number(node.dataset.id) === id);
    const node = list.querySelector(".on");
    if (node && !quietly) node.scrollIntoView({ block: "nearest" });
    const r = byId.get(id);
    detail.dataset.at = r?.at ?? "";
    ask(id);
  };

  const paint = () => {
    all.setAttribute("aria-pressed", !traceAt.failed);
    failed.setAttribute("aria-pressed", traceAt.failed);
    const rows = shown();
    list.replaceChildren();
    for (const r of rows) {
      const row = el("div", `tr-row ${r.kind} ${r.state}`);
      row.dataset.id = r.id;
      row.style.paddingLeft = `${8 + r.depth * 16}px`;
      const twist = el("span", `twist${r.foldable ? "" : " leaf"}${traceAt.folded.has(r.id) ? "" : " open"}`, r.foldable ? "›" : "");
      twist.onclick = (e) => {
        e.stopPropagation();
        fold(r.id, !traceAt.folded.has(r.id));
      };
      const title = el("span", "title", r.title);
      title.title = r.title;
      const times = el("span", "times");
      if (r.model) times.appendChild(el("span", "m", r.model));
      if (r.tool) times.appendChild(el("span", "t", r.tool));
      row.append(twist, el("span", "mark", TRACE_MARKS[r.state] || ""), el("span", "n", r.number ? String(r.number) : ""), title, times);
      row.onclick = () => choose(r.id, true);
      row.ondblclick = () => (r.at != null ? showStep(r.at) : r.foldable && fold(r.id, !traceAt.folded.has(r.id)));
      list.appendChild(row);
    }
    if (!rows.length) list.appendChild(el("div", "none", traceAt.failed ? "Nothing failed." : "Nothing is recorded yet."));
    if (rows.length && !rows.some((r) => r.id === traceAt.chosen)) traceAt.chosen = rows[rows.length - 1].id;
    for (const node of list.children) node.classList.toggle("on", Number(node.dataset.id) === traceAt.chosen);
  };

  const fold = (id, to) => {
    if (to) traceAt.folded.add(id);
    else traceAt.folded.delete(id);
    paint();
    choose(traceAt.chosen, true);
  };

  all.onclick = () => {
    traceAt.failed = false;
    paint();
    choose(traceAt.chosen);
  };
  failed.onclick = () => {
    traceAt.failed = true;
    paint();
    choose(traceAt.chosen);
  };
  foldAll.onclick = () => {
    for (const r of b.rows) if (r.foldable) traceAt.folded.add(r.id);
    paint();
    choose(traceAt.chosen);
  };
  unfoldAll.onclick = () => {
    traceAt.folded.clear();
    paint();
    choose(traceAt.chosen);
  };

  list.onkeydown = (e) => {
    const rows = shown();
    const at = rows.findIndex((r) => r.id === traceAt.chosen);
    const r = rows[at];
    const page = Math.max(1, Math.floor(list.clientHeight / 26) - 1);
    const to = { ArrowDown: at + 1, j: at + 1, ArrowUp: at - 1, k: at - 1, PageDown: at + page, PageUp: at - page, Home: 0, End: rows.length - 1 }[e.key];
    if (to !== undefined) {
      e.preventDefault();
      const next = rows[Math.max(0, Math.min(rows.length - 1, to))];
      if (next) choose(next.id);
    } else if (e.key === "ArrowLeft" && r) {
      e.preventDefault();
      if (r.foldable && !traceAt.folded.has(r.id)) fold(r.id, true);
      else {
        // From inside a run, left goes to the run.
        const up = rows.slice(0, at).reverse().find((x) => x.depth < r.depth);
        if (up) choose(up.id);
      }
    } else if (e.key === "ArrowRight" && r?.foldable) {
      e.preventDefault();
      fold(r.id, false);
    } else if (e.key === "Enter" && r) {
      e.preventDefault();
      if (r.at != null) showStep(r.at);
      else if (r.foldable) fold(r.id, !traceAt.folded.has(r.id));
    } else if (e.key === "f") {
      e.preventDefault();
      if (b.failed) (traceAt.failed ? all : failed).click();
    }
  };

  paint();
  // Once it is on the page: where it was scrolled to, or the step chosen in view.
  requestAnimationFrame(() => {
    if (top != null && b.chosen == null) list.scrollTop = top;
    else list.querySelector(".on")?.scrollIntoView({ block: "center" });
    detail.scrollTop = beforeTop;
    if (traceAt.chosen != null) choose(traceAt.chosen, true);
    if (walking || document.activeElement === $("sheet-close")) list.focus();
  });
  // A session at work is read again as it goes.
  clearTimeout(traceAt.timer);
  if (b.running) {
    traceAt.timer = setTimeout(() => {
      // Asked of narsil directly: reading it again is not the user running a command.
      const open = () => sheetId === "trace" && !$("veil").hidden;
      // (Still open when the answer comes, or it was closed meanwhile and stays closed.)
      if (open()) call("command", { text: "/trace" }).then((r) => open() && took(r, "/trace"));
    }, 2500);
  }
  return root;
}

// What narsil said of a step: its lines, each in its tone.
function traceStep(step) {
  const detail = $("trace-detail");
  if (!detail || step.id !== traceAt.chosen) return;
  const top = Number(detail.dataset.shown) === step.id ? detail.scrollTop : 0;
  detail.dataset.shown = step.id;
  const head = el("div", "trace-acts");
  const text = step.lines.map((l) => l[1]).join("\n");
  if (detail.dataset.at) {
    const show = el("button", "plain", "Show in the conversation");
    show.type = "button";
    show.onclick = () => showStep(Number(detail.dataset.at));
    head.appendChild(show);
  }
  head.appendChild(copier("Copy", text));
  const body = el("div", "trace-lines");
  for (const [tone, line] of step.lines) body.appendChild(el("div", tone, line || " "));
  detail.replaceChildren(head, body);
  detail.scrollTop = top;
}

function showStep(key) {
  shut();
  goRow(key);
}

let sheetId = null;
// The command that made the sheet shown, and those that made the sheets it was
// reached through, each with where it was scrolled to and what it was filtered by.
let sheetCmd = null;
let sheetAgain = null;
let trail = [];
let returning = null;

function show(sheet, cmd) {
  const body = $("sheet-body");
  const open = !$("veil").hidden;
  const same = sheetId === sheet.id && open;
  const back = returning;
  returning = null;
  if (!same && !back) {
    if (open && sheet.deeper && sheetCmd) trail.push({ cmd: sheetCmd, at: body.scrollTop, filter: $("sheet-filter").value });
    else if (!sheet.deeper) trail = [];
  }
  if (sheet.cmd || cmd) sheetCmd = sheet.cmd || cmd;
  sheetAgain = sheet.again || null;
  $("sheet").classList.toggle("wide", !!sheet.wide);
  if (!same && sheet.id === "trace") traceAt = { chosen: null, folded: new Set(), failed: false, timer: traceAt.timer };
  $("sheet-back").hidden = trail.length === 0;
  $("sheet-again").hidden = !sheetAgain;
  const at = same ? body.scrollTop : back ? back.at : 0;
  sheetId = sheet.id;
  $("sheet-title").textContent = sheet.title;
  $("sheet-hint").textContent = sheet.hint || "";
  $("sheet-hint").hidden = !sheet.hint;
  const filter = $("sheet-filter");
  filter.hidden = sheet.filter === undefined;
  if (!same) filter.value = back ? back.filter : sheet.filter || "";
  body.replaceChildren(...sheet.blocks.map(block));
  $("veil").hidden = false;
  sift();
  // A log is read from its end.
  body.scrollTop = same || back ? at : sheet.end ? body.scrollHeight : 0;
  if (!same) (filter.hidden ? $("sheet-close") : filter).focus();
}

// Back to the sheet this one was opened from.
function sheetBack() {
  const was = trail.pop();
  if (!was) return false;
  returning = was;
  run(was.cmd);
  return true;
}

function shut() {
  if ($("veil").hidden) return false;
  $("veil").hidden = true;
  sheetId = null;
  sheetCmd = null;
  trail = [];
  // A theme that was only being tried on comes off.
  tryOn(themeKept);
  $("input").focus();
  return true;
}

// Keep the rows that have every word typed in the filter, and the headings that still have rows.
function sift() {
  const words = $("sheet-filter").hidden ? [] : $("sheet-filter").value.toLowerCase().split(/\s+/).filter(Boolean);
  for (const box of $("sheet-body").children) {
    const rows = box.querySelectorAll(".filtered");
    let left = 0;
    for (const row of rows) {
      const has = row.textContent.toLowerCase();
      row.hidden = !words.every((w) => has.includes(w));
      if (!row.hidden) left += 1;
    }
    box.hidden = rows.length > 0 && left === 0;
  }
}

$("sheet-filter").addEventListener("input", sift);
$("sheet-close").onclick = shut;
$("sheet-back").onclick = sheetBack;
$("sheet-again").onclick = () => sheetAgain && run(sheetAgain);
$("veil").addEventListener("mousedown", (e) => {
  if (e.target !== $("veil")) return;
  // The click is not let through: it would take the focus from the message box again.
  e.preventDefault();
  shut();
});

// ---- the super bar ------------------------------------------------------------------
//
// The drawer over the message box while a command is being typed: every command
// in its section, what each would do and how things stand with it now, the
// sessions and themes a few letters find, and, for the commands that take one
// of a few things, those things to choose among. It reads what is in the message
// box and nothing else: typing is how it is searched.

// The commands whose choices the bar offers itself.
const CHOOSERS = { "/theme": null, "/model": "All models…", "/provider": "All providers…", "/logs": "Everything" };
// What a chooser offers after its choices: the same, laid out in a sheet.
const AFTER = { "/theme": "Side by side…" };
const GLYPHS = { Recent: "↺", Goal: "◎", Session: "❏", Model: "✦", Memory: "❖", View: "◐", Inspect: "⌕", System: "⚙" };

const bar = {
  open: false,
  // What the list was last built for: when it changes, the list comes in afresh.
  shape: "",
  section: 0,
  picks: [],
  pick: 0,
  // How things stand, as narsil last said: what does not apply, and what is so now.
  info: { off: {}, state: {} },
  // The choices of each chooser, once asked for.
  choices: {},
  // The directories that fit what is typed after /cd: what was typed, and what narsil found.
  dirs: { typed: null, found: null, before: null },
  // What was in the message box before the bar was called up over it.
  draft: null,
};

// What the message box says the bar should show: nothing; the commands, searched
// by `query`; or the choices of `cmd`, searched by `query`.
function reading() {
  // A directory may have spaces in it: everything after `/cd ` is the directory.
  const cd = $("input").value.match(/^\/cd\s+(.*)$/);
  if (cd && !cd[1].includes("\n")) return { level: "dirs", cmd: "/cd", typed: cd[1], query: cd[1] };
  const m = $("input").value.match(/^(\/\S*)(?:(\s+)(\S*))?$/);
  if (!m) return null;
  if (m[2] === undefined) return { level: "commands", query: m[1].slice(1).toLowerCase() };
  if (m[1] in CHOOSERS) return { level: "choices", cmd: m[1], query: m[3].toLowerCase() };
  return null;
}

// How well `text` answers `query`, and which of its letters did: the letters of
// the query in order, the sooner and the closer together the better. Null: not at all.
function fuzzy(query, text) {
  if (!query) return { score: 0, at: [] };
  const lower = text.toLowerCase();
  const at = [];
  let from = 0;
  let score = 0;
  for (const ch of query) {
    const found = lower.indexOf(ch, from);
    if (found < 0) return null;
    score += found === from ? 3 : 1;
    if (found === 0 || /[\s/_-]/.test(lower[found - 1])) score += 4;
    at.push(found);
    from = found + 1;
  }
  if (lower.startsWith(query)) score += 20;
  return { score: score - at[0] - text.length / 50, at };
}

// `text` with the letters at `at` marked.
function lit(text, at) {
  const out = document.createDocumentFragment();
  let last = 0;
  for (const i of at || []) {
    if (i > last) out.appendChild(document.createTextNode(text.slice(last, i)));
    out.appendChild(el("mark", "", text[i]));
    last = i + 1;
  }
  out.appendChild(document.createTextNode(text.slice(last)));
  return out;
}

function barTabs() {
  const recent = kept.get("recent", []).filter((n) => commands.some((c) => c.name === n));
  return [...(recent.length ? [{ name: "Recent", commands: recent }] : []), ...sections];
}

function commandPick(c, section, match) {
  return {
    kind: "command",
    name: c.name,
    args: c.args,
    does: c.does,
    glyph: GLYPHS[section] || "/",
    at: match?.at,
    off: bar.info.off[c.name] || (c.here ? null : "in the TUI only, for now"),
    hard: !!bar.info.off[c.name],
    now: bar.info.state[c.name],
    command: c,
  };
}

// The directories to go to: where what is typed leads, then the folders that fit it.
function dirPicks(want) {
  // (The list before is not trusted to say that what is typed now is a directory.)
  const found = bar.dirs.found || (bar.dirs.before && { ...bar.dirs.before, is_dir: false });
  const picks = [];
  if (!want.typed) picks.push({ kind: "choice", name: "Choose a folder…", does: "in the system's own window", glyph: "…", run: "/cd" });
  if (!found) return [...picks, { kind: "nothing", name: "Listing…" }];
  if (found.away) return [{ kind: "nothing", name: "Type a directory of that machine, then Enter" }];
  if (found.is_dir) picks.unshift({ kind: "choice", name: `Work in ${want.typed}`, does: "narsil works there from now on", glyph: "↵", run: `/cd ${want.typed}` });
  // What has been typed of the name being looked for is lit in each that fits.
  const from = want.typed.lastIndexOf("/") + 1;
  const typedName = want.typed.length - from;
  for (const dir of found.items) {
    const name = dir.slice(from);
    const at = dir.toLowerCase().startsWith(want.typed.toLowerCase()) ? Array.from({ length: typedName }, (_, i) => i) : [];
    picks.push({ kind: "dir", name, at, glyph: "▸", does: dir === "../" ? "the folder above" : dir === "~/" ? "your home folder" : "", dir });
  }
  if (!picks.length) picks.push({ kind: "nothing", name: `No folder here starts with ${want.typed.slice(from)}` });
  return picks;
}

function barPicks(want) {
  if (want.level === "dirs") return dirPicks(want);
  if (want.level === "choices") {
    const found = bar.choices[want.cmd];
    const picks = [];
    if (CHOOSERS[want.cmd] && !want.query) picks.push({ kind: "choice", name: CHOOSERS[want.cmd], glyph: "…", run: want.cmd });
    // Still being listed: what does not wait on the list is there already.
    if (!found) return [...picks, { kind: "nothing", name: "Listing…" }];
    for (const it of found.items) {
      const match = fuzzy(want.query, it.name);
      if (!match) continue;
      picks.push({
        kind: "choice",
        name: it.name,
        does: it.about,
        at: match.at,
        score: match.score,
        glyph: "·",
        theme: want.cmd === "/theme" ? it.name : null,
        now: it.name === found.current ? "now" : null,
        run: `${want.cmd} ${it.name}`,
      });
    }
    if (want.query) picks.sort((a, b) => (b.score || 0) - (a.score || 0));
    else if (AFTER[want.cmd] && found.items.length) picks.push({ kind: "choice", name: AFTER[want.cmd], glyph: "…", run: want.cmd });
    return picks.length ? picks : [{ kind: "nothing", name: `Nothing called ${want.query}` }];
  }
  const tabs = barTabs();
  if (!want.query) {
    const tab = tabs[Math.min(bar.section, tabs.length - 1)];
    return tab.commands.map((n) => commands.find((c) => c.name === n)).filter(Boolean).map((c) => commandPick(c, tab.name));
  }
  const sectionOf = (name) => sections.find((s) => s.commands.includes(name))?.name;
  const picks = [];
  for (const c of commands) {
    const match = fuzzy(want.query, c.name.slice(1));
    if (match) picks.push({ ...commandPick(c, sectionOf(c.name), { at: match.at.map((i) => i + 1) }), score: match.score + 30 });
  }
  for (const s of listed) {
    const match = fuzzy(want.query, s.title);
    if (match && match.score > 0) picks.push({ kind: "session", name: s.title, does: `${s.folder} · ${s.age}`, at: match.at, glyph: "→", score: match.score, id: s.id });
  }
  for (const t of themes) {
    const match = fuzzy(want.query, t.name);
    if (match && match.score > 8) picks.push({ kind: "choice", name: t.name, does: "theme", at: match.at, glyph: "·", theme: t.name, score: match.score, run: `/theme ${t.name}` });
  }
  picks.sort((a, b) => b.score - a.score);
  return picks.length ? picks.slice(0, 40) : [{ kind: "nothing", name: `No command, session or theme answers to ${want.query}` }];
}

function pickRow(p, i) {
  if (p.kind === "nothing") return el("div", "pick nothing", p.name);
  const row = el("div", `pick ${p.kind}${p.off ? " off" : ""}`);
  row.dataset.name = p.name;
  const theme = p.theme && themeNamed(p.theme);
  if (theme && theme.colors.bg) {
    const glyph = el("span", "glyph dots");
    glyph.style.setProperty("--sw-bg", theme.colors.bg);
    for (const paint of ["accent", "good", "bad"]) {
      const dot = el("i");
      dot.style.background = theme.colors[paint];
      glyph.appendChild(dot);
    }
    row.appendChild(glyph);
  } else {
    row.appendChild(el("span", "glyph", p.glyph));
  }
  const name = el("b");
  name.appendChild(lit(p.name, p.at));
  if (p.args) name.appendChild(el("span", "args", p.args));
  row.append(name, el("span", "does", p.does || ""), el("span", "now", p.off || p.now || ""));
  row.onmousemove = () => {
    if (bar.pick !== i) light(i);
  };
  row.onmousedown = (e) => {
    e.preventDefault();
    light(i);
    takePick();
  };
  return row;
}

// Put the light on pick `i`: off the row it was on and onto this one, and nothing else touched.
function light(i) {
  bar.pick = i;
  const list = $("super-list");
  const row = list.children[i];
  for (const was of list.querySelectorAll(".pick.on")) if (was !== row) was.classList.remove("on");
  row?.classList.add("on");
  row?.scrollIntoView({ block: "nearest" });
  const p = bar.picks[i];
  // A theme with the light on it is tried on.
  tryOn(p?.theme || themeKept);
  const say = $("super-foot").querySelector(".say");
  if (say) say.textContent = p?.off ? p.off : "";
}

function foot(want) {
  const keys =
    want.level === "dirs"
      ? [["↑↓", "choose"], ["↵", "go in, or work there"], ["tab", "complete"], ["esc", "back"]]
      : want.level === "choices"
      ? [["↑↓", "choose"], ["↵", "use it"], ["esc", "back"]]
      : want.query
        ? [["↑↓", "move"], ["↵", "run"], ["tab", "complete"], ["esc", "close"]]
        : [["↑↓", "move"], ["←→", "sections"], ["↵", "run"], ["tab", "complete"], ["esc", "close"]];
  const box = $("super-foot");
  box.replaceChildren(
    ...keys.map(([key, does]) => {
      const hint = el("span");
      hint.append(el("kbd", "", key), document.createTextNode(does));
      return hint;
    }),
    el("span", "say"),
  );
}

// Draw the bar for what the message box now says, or put it away.
function superBar() {
  const want = reading();
  const box = $("super");
  if (!want) {
    if (bar.open) {
      bar.open = false;
      bar.shape = "";
      box.hidden = true;
      tryOn(themeKept);
    }
    return;
  }
  if (!bar.open) {
    bar.open = true;
    bar.section = 0;
    bar.choices = {};
    bar.dirs = { typed: null, found: null, before: null };
    // How things stand is asked each time the bar comes up. It is drawn at once with what
    // was last known, and again only if that has changed, so nothing is waited for.
    invoke("bar", {}).then((info) => {
      const same = JSON.stringify(info) === JSON.stringify(bar.info);
      bar.info = info;
      if (info.offered) offer(info.offered);
      if (bar.open && !same) superBar();
    }, () => {});
  }
  if (want.level === "choices" && !(want.cmd in bar.choices)) {
    bar.choices[want.cmd] = null;
    invoke("bar", { choices: want.cmd }).then(
      (found) => {
        bar.choices[want.cmd] = found;
        if (bar.open) superBar();
      },
      (e) => {
        bar.choices[want.cmd] = { items: [], current: null };
        trouble(String(e));
      },
    );
  }

  if (want.level === "dirs" && bar.dirs.typed !== want.typed) {
    // Asked at each letter; an answer to what is no longer typed is let go. What was listed
    // for the letters before stays in sight until the new list is here, so the rows do not blink.
    const typed = want.typed;
    bar.dirs = { typed, found: null, before: bar.dirs.found || bar.dirs.before };
    invoke("directories", { typed }).then(
      (found) => {
        if (bar.dirs.typed !== typed) return;
        bar.dirs.found = found;
        if (bar.open) superBar();
      },
      () => {
        if (bar.dirs.typed !== typed) return;
        bar.dirs.found = { here: "", items: [], is_dir: false, away: false };
        if (bar.open) superBar();
      },
    );
  }

  const tabs = $("super-tabs");
  if (want.level === "dirs") {
    const crumb = el("button", "tab crumb", "/cd");
    crumb.type = "button";
    crumb.onmousedown = (e) => {
      e.preventDefault();
      setInput("/");
    };
    // Cut at its start when it is too long for the row: the end of a path is what tells it apart.
    const here = el("span", "cd-from", `\u200e${(bar.dirs.found || bar.dirs.before)?.here || ""}`);
    here.title = "Where this session works now";
    tabs.replaceChildren(crumb, here);
  } else if (want.level === "choices") {
    const crumb = el("button", "tab crumb", want.cmd);
    crumb.type = "button";
    crumb.onmousedown = (e) => {
      e.preventDefault();
      setInput("/");
    };
    tabs.replaceChildren(crumb);
  } else {
    bar.section = Math.min(bar.section, barTabs().length - 1);
    tabs.replaceChildren(
      ...barTabs().map((t, i) => {
        const tab = el("button", `tab${!want.query && i === bar.section ? " on" : ""}`, t.name);
        tab.type = "button";
        tab.onmousedown = (e) => {
          e.preventDefault();
          bar.section = i;
          setInput("/");
        };
        return tab;
      }),
    );
    // The first section is shown from the start of the row, not from wherever it was left.
    if (bar.section === 0 || want.query) tabs.scrollLeft = 0;
    else tabs.querySelector(".on")?.scrollIntoView({ block: "nearest", inline: "nearest" });
  }

  bar.picks = barPicks(want);
  const shape = want.level === "dirs" ? `dirs:${want.typed}` : `${want.level}:${want.cmd || ""}:${want.query ? "search" : bar.section}:${bar.choices[want.cmd] ? "known" : ""}`;
  const list = $("super-list");
  const changed = shape !== bar.shape;
  list.replaceChildren(...bar.picks.map(pickRow));
  foot(want);
  box.hidden = false;
  box.style.bottom = `${$("composer").parentElement.clientHeight - $("composer").offsetTop + 6}px`;
  let at = changed || want.query ? 0 : Math.min(bar.pick, bar.picks.length - 1);
  if (changed && want.level === "choices" && !want.query) {
    // The choices open with the light on the one in force.
    const now = bar.picks.findIndex((p) => p.now === "now");
    if (now >= 0 && !CHOOSERS[want.cmd]) at = now;
  }
  bar.shape = shape;
  light(at);
}

function shake() {
  const row = $("super-list").children[bar.pick];
  if (!row) return;
  row.classList.remove("no");
  void row.offsetWidth;
  row.classList.add("no");
}

// Take what the light is on.
function takePick() {
  const p = bar.picks[bar.pick];
  if (!p || p.kind === "nothing") return shake();
  if (p.kind === "session") {
    closeBar();
    open(p.id);
    return;
  }
  if (p.kind === "dir") {
    // Into the folder: it is what is typed now, and its own folders are listed.
    setInput(`/cd ${p.dir}`);
    return;
  }
  if (p.kind === "choice") {
    // The theme chosen stays on while narsil is told to keep it.
    if (p.theme) themeKept = p.theme;
    closeBar();
    run(p.run);
    return;
  }
  // A command that does not apply now says why, and is not run.
  if (p.hard) {
    shake();
    trouble(`${p.name}: ${p.off}`, true);
    return;
  }
  if (p.name in CHOOSERS || (p.args && !p.args.startsWith("["))) {
    setInput(`${p.name} `);
    return;
  }
  closeBar();
  run(p.name);
}

// Put the bar away. What was being written before it was called up comes back.
function closeBar() {
  const draft = bar.draft;
  bar.draft = null;
  setInput(draft || "");
}

// The key that calls the bar up over whatever is being written, and puts it away again.
function summon() {
  if (bar.open) return closeBar();
  if (!$("veil").hidden) shut();
  const was = $("input").value;
  bar.draft = was.trim() ? was : null;
  setInput("/");
}

function barKey(e) {
  const want = reading();
  if (!bar.open || !want) return false;
  const n = bar.picks.length;
  if (e.key === "ArrowDown" || e.key === "ArrowUp") {
    light((bar.pick + (e.key === "ArrowDown" ? 1 : n - 1)) % n);
  } else if ((e.key === "ArrowRight" || e.key === "ArrowLeft") && want.level === "commands" && !want.query) {
    const tabs = barTabs().length;
    bar.section = (bar.section + (e.key === "ArrowRight" ? 1 : tabs - 1)) % tabs;
    superBar();
  } else if (e.key === "Tab") {
    const p = bar.picks[bar.pick];
    if (p?.kind === "command") setInput(`${p.name} `);
    else if (p?.kind === "dir") setInput(`/cd ${p.dir}`);
    // The first folder that fits, when the light is on "Work in…" and there is more to type.
    else if (want.level === "dirs" && bar.picks.some((q) => q.kind === "dir")) setInput(`/cd ${bar.picks.find((q) => q.kind === "dir").dir}`);
    else if (p?.kind === "choice" && p.run.includes(" ")) setInput(p.run);
    else shake();
  } else if (e.key === "Enter" && !e.shiftKey && !e.isComposing && e.keyCode !== 229) {
    takePick();
  } else if (e.key === "Escape") {
    if (want.level === "choices" || want.level === "dirs") setInput("/");
    else closeBar();
  } else {
    return false;
  }
  e.preventDefault();
  e.stopPropagation();
  return true;
}

// ---- sending -----------------------------------------------------------------------

async function send() {
  const input = $("input");
  const typed = input.value.trim();
  if (!typed && chips.length === 0) {
    if (running) call("interrupt");
    return;
  }
  if (typed.startsWith("/") && chips.length === 0) {
    const word = typed.split(/\s/)[0];
    // A path at the head of what is said (/var/log/…) is something said, and not a command.
    if (word.startsWith("//") || !word.slice(1).includes("/") || commands.some((c) => c.name === word)) {
      setInput("");
      const r = await run(typed);
      // Not a command after all: what was typed is not lost with it.
      if (r?.flash?.startsWith("unknown command") && !$("input").value) setInput(typed);
      return;
    }
  }
  const waiting = chips;
  const parts = [typed, ...waiting.map(chipText)].filter(Boolean);
  const files = waiting.filter((c) => c.kind === "file").map((c) => c.shown);
  if (files.length) parts.push(files.join(" "));
  const text = parts.join("\n\n");
  const images = waiting.filter((c) => c.kind === "image").map((c) => c.path);
  chips = [];
  drawChips();
  setInput("");
  const sent = await call("send", { text, images });
  if (!sent) {
    // Nothing was sent: what was typed is given back.
    chips = waiting;
    drawChips();
    setInput(typed);
    return;
  }
  if (sent.talk) patch(sent.talk);
  refresh();
}

$("composer").addEventListener("submit", (e) => {
  e.preventDefault();
  send();
});

$("input").addEventListener("input", () => {
  // Written over the bar's own slash: there is no draft to come back to.
  if (!reading()) bar.draft = null;
  grow();
});

$("input").addEventListener("keydown", (e) => {
  if (barKey(e)) return;
  // (229: the Enter that ends a word being composed, which WebKit says is no longer composing.)
  if (e.key === "Enter" && !e.shiftKey && !e.isComposing && e.keyCode !== 229) {
    e.preventDefault();
    // Enter with nothing typed does nothing: stopping a run is Esc, or the button.
    if ($("input").value.trim() || chips.length) send();
  } else if (e.key === "Backspace" && !$("input").value && chips.length) {
    // Backspace in an empty message takes the last thing brought to it.
    chips.pop();
    drawChips();
  }
});

$("new").onclick = fresh;
// Every session at once: asked about before it is done, and saying how many go.
$("clear").onclick = () => run("//deleteall");
// A right-click where the list has no session offers the same.
$("sessions").oncontextmenu = (e) => {
  if (e.target.closest(".session") || !listed.length) return;
  e.preventDefault();
  e.stopPropagation();
  menu(e, [
    { label: "New session", run: fresh },
    null,
    { label: "Delete all sessions…", danger: true, run: () => run("//deleteall") },
  ]);
};

// Where the session works is a click from the system's own window for choosing a
// directory: in the bar over the conversation, and under the greeting before there is one.
for (const where of [$("place"), $("where")]) {
  where.onclick = () => run("/cd");
  where.onkeydown = (e) => e.key === "Enter" && run("/cd");
}

// How large everything is drawn.
function zoom(to) {
  const level = Math.min(2, Math.max(0.6, Math.round(to * 10) / 10));
  kept.set("zoom", level);
  call("zoom", { level });
  trouble(`${Math.round(level * 100)}%`, true);
}

document.addEventListener("keydown", (e) => {
  // On a Mac the window's keys are ⌘'s: Ctrl's are the text's own (Ctrl+N next line, Ctrl+K cut to its end).
  const mod = mac ? e.metaKey : e.ctrlKey;
  const key = e.key.toLowerCase();
  if (e.keyCode === 229) return;
  if (mod && key === "k") {
    e.preventDefault();
    summon();
  } else if (e.key === "Escape" && (unmenu() || shut())) {
    e.preventDefault();
  } else if (!$("veil").hidden) {
    // A sheet is open: keys are its own. Back is back to the sheet it was opened from.
    const typing = /^(INPUT|TEXTAREA)$/.test(document.activeElement?.tagName || "");
    if ((e.altKey && e.key === "ArrowLeft") || (e.key === "Backspace" && !typing)) {
      if (sheetBack()) e.preventDefault();
    }
  } else if (mod && key === "b") {
    e.preventDefault();
    setSide(document.body.classList.contains("noside"));
  } else if (mod && key === "f") {
    e.preventDefault();
    if (!sideIs()) setSide(true);
    $("session-find").focus();
    $("session-find").select();
  } else if (mod && key === "o" && !$("vault").hidden) {
    e.preventDefault();
    if (!sideIs()) setSide(true);
    vaultOpen(true);
    $("vault-find").focus();
  } else if (mod && key === "t") {
    e.preventDefault();
    newTab();
  } else if (mod && key === "w" && tabs.length > 1) {
    e.preventDefault();
    closeTab(tabAt);
  } else if (e.ctrlKey && (e.key === "Tab" || e.key === "PageDown" || e.key === "PageUp") && tabs.length > 1) {
    e.preventDefault();
    const step = e.key === "PageUp" || (e.key === "Tab" && e.shiftKey) ? -1 : 1;
    goTab((tabAt + step + tabs.length) % tabs.length);
  } else if (mod && /^[1-9]$/.test(e.key) && tabs.length > 1) {
    e.preventDefault();
    goTab(Number(e.key) - 1);
  } else if (e.key === "Escape" && running) {
    e.preventDefault();
    call("interrupt");
  } else if (mod && e.key === ".") {
    e.preventDefault();
    togglePanel();
  } else if (mod && key === "n") {
    e.preventDefault();
    fresh();
  } else if (mod && e.shiftKey && key === "c") {
    e.preventDefault();
    const last = [...document.querySelectorAll("#rows .row.prose")].pop();
    if (last) copyText(last.dataset.text).then((done) => trouble(done ? "Copied the last reply as it was written" : "Could not copy", done));
  } else if (mod && (e.key === "=" || e.key === "+")) {
    e.preventDefault();
    zoom(kept.get("zoom", 1) + 0.1);
  } else if (mod && e.key === "-") {
    e.preventDefault();
    zoom(kept.get("zoom", 1) - 0.1);
  } else if (mod && e.key === "0") {
    e.preventDefault();
    zoom(1);
  } else if (!e.metaKey && !e.ctrlKey && !e.altKey && e.key.length === 1 && !/^(INPUT|TEXTAREA)$/.test(document.activeElement?.tagName || "") && !(e.key === " " && document.activeElement?.tagName === "BUTTON") && !window.getSelection()?.toString()) {
    // Typing anywhere goes to the one place there is to type.
    $("input").focus();
  }
});

// A link in a reply is opened where links are opened, not in the window.
document.addEventListener("click", (e) => {
  const link = e.target.closest?.("a[href]");
  if (!link) return;
  e.preventDefault();
  const url = link.getAttribute("href");
  if (url.startsWith("narsil-note:")) {
    // A note's link to another note: that note, in the sheet.
    run(`//notelink ${url.slice("narsil-note:".length)}`);
  } else if (/^(https?:|mailto:)/i.test(url)) {
    invoke("open_link", { url }).then(
      () => trouble(`Opened ${url}`, true),
      () => copyText(url).then(() => trouble(`Copied ${url}`, true)),
    );
  } else {
    copyText(url).then(() => trouble(`Copied ${url}`, true));
  }
});

// A link is not followed by the middle button either: the window shows narsil and nothing else.
document.addEventListener("auxclick", (e) => {
  if (e.target.closest?.("a[href]")) e.preventDefault();
});

// The window's own menu offers reloading the page, which means nothing here, and
// on a link offers opening it in the window, which is not what the window is for.
document.addEventListener("contextmenu", (e) => {
  if (e.target.closest?.("a[href]") || (!window.getSelection()?.toString() && e.target !== $("input"))) e.preventDefault();
});

// ---- starting -----------------------------------------------------------------

listen("narsil:patch", (event) => {
  const was = running;
  patch(event.payload);
  // A run that began or ended changes how the sidebar shows its session.
  if (was !== running) refresh();
});

// The daemon went away (restarted from a terminal, updated, stopped). The window
// takes up with the next one where it was: the conversation is opened again, which
// connects (and starts a daemon if none is up).
listen("narsil:lost", async (event) => {
  trouble(`${event.payload}; connecting again…`);
  await new Promise((done) => setTimeout(done, 1500));
  try {
    const talk = current ? await invoke("open_session", { id: current }) : await invoke("resync");
    patch(talk);
    refresh();
    readPanel();
    trouble("connected to the daemon again", true);
  } catch (e) {
    trouble(`the daemon is not answering: ${e}. /daemonrestart starts it again.`);
  }
  readDaemon();
});

// ---- the daemon's light ---------------------------------------------------------
//
// At the foot of the sidebar: lit while the daemon answers, and saying which narsil
// this is. A click says more and restarts it; beside it, when there is a newer
// narsil, the way to it.

let version = "";
let daemon = null;
let release = null;
let renewing = "";

function lasted(secs) {
  if (secs < 90) return "a minute";
  if (secs < 5400) return `${Math.round(secs / 60)} minutes`;
  if (secs < 129600) return `${Math.round(secs / 3600)} hours`;
  return `${Math.round(secs / 86400)} days`;
}

// A daemon older than the window is told of in words once, as the window opens, and
// not again for the same daemon: after that the light is amber and says which it is.
function sayStale(d) {
  const which = d.stale ? `${d.version} under ${version}` : "";
  if (which && kept.get("staleSaid", "") !== which) trouble(d.stale, true, 12000);
  kept.set("staleSaid", which);
}

function drawDaemon() {
  const light = $("daemon");
  light.className = renewing ? "busy" : !daemon ? "" : !daemon.up ? "down" : daemon.stale ? "stale" : "up";
  // One that is another narsil than the window is named beside it.
  const other = daemon?.up && daemon.stale && daemon.version !== version ? ` · daemon ${daemon.version}` : "";
  $("daemon-word").textContent = renewing || `narsil ${version}${other}`;
  light.title = renewing
    ? ""
    : !daemon
      ? "The daemon"
      : !daemon.up
        ? `The daemon is not answering: ${daemon.word}`
        : daemon.stale
          ? `${daemon.stale} Click for more.`
          : `The daemon is narsil ${daemon.version}, up ${lasted(daemon.uptime)}. Click to restart it.`;
  const up = $("update");
  up.hidden = !release?.newer || !!renewing;
  if (release?.newer) up.title = `narsil ${release.latest} is out: update`;
}

async function readDaemon() {
  try {
    daemon = await invoke("daemon_state");
  } catch (e) {
    daemon = { up: false, word: String(e) };
  }
  drawDaemon();
  drawPhones();
  return daemon;
}

// The phones connected to narsil now: a mark by the daemon's light, and one on the session
// each is in, in the sidebar and among the tabs.
const PHONE_ICON = '<svg viewBox="0 0 16 16" width="11" height="11" aria-hidden="true"><rect x="4.25" y="1.75" width="7.5" height="12.5" rx="1.8" fill="none" stroke="currentColor" stroke-width="1.4"/><path d="M7 12h2" stroke="currentColor" stroke-width="1.4" stroke-linecap="round"/></svg>';
let phonesSeen = "";
const phonesHere = () => (daemon && daemon.phones) || [];
// The names of the phones in a session, or in one of its subagents.
const phonesIn = (id) => phonesHere().filter((p) => id && (p.session === id || p.root === id)).map((p) => p.name);

function phoneMark(names) {
  const mark = el("span", "phone-here");
  mark.innerHTML = PHONE_ICON;
  mark.title = `${names.join(", ")} ${names.length === 1 ? "is" : "are"} in this session`;
  mark.setAttribute("role", "img");
  mark.setAttribute("aria-label", mark.title);
  return mark;
}

function drawPhones() {
  const here = phonesHere();
  const button = $("phone");
  button.hidden = !here.length;
  if (here.length) {
    $("phone-word").textContent = here.length === 1 ? here[0].name : `${here.length} phones`;
    const where = (p) => {
      const s = listed.find((s) => s.id === p.root || s.id === p.session);
      return s ? `${p.name}, in “${s.title}”` : `${p.name}, in no session yet`;
    };
    button.title = `Connected: ${here.map(where).join("; ")}. Click for /phone`;
    button.setAttribute("aria-label", button.title);
  }
  // The lists are drawn again only when a phone has come, gone or moved.
  const now = JSON.stringify(here);
  if (now !== phonesSeen) {
    phonesSeen = now;
    drawSessions();
    drawTabs();
  }
}

// Ask whether there is a newer narsil. `loud` says what was found either way.
async function checkRelease(loud) {
  try {
    release = await invoke("update_check");
    if (loud) trouble(release.newer ? `narsil ${release.latest} is out` : `this is the latest narsil (${release.latest})`, true);
  } catch (e) {
    if (loud) trouble(`could not ask for the latest release: ${e}`);
  }
  drawDaemon();
}

async function restartDaemon() {
  if (renewing) return;
  renewing = "restarting…";
  drawDaemon();
  await run("/daemonrestart", true);
  renewing = "";
  await readDaemon();
}

async function updateNarsil() {
  if (renewing || !release) return;
  const yes = await ask({
    title: `Update narsil to ${release.latest}?`,
    text:
      `This is narsil ${release.ours}, installed with ${release.how}. ` +
      (release.checkout ? `It is built again from that checkout as it stands: pull it first to have ${release.latest}. ` : "") +
      "The daemon is restarted on the new version; sessions and work in flight are kept.",
    yes: "Update",
    no: "Not now",
  });
  if (!yes) return;
  renewing = "updating…";
  drawDaemon();
  const done = await call("update_run");
  renewing = "";
  await readDaemon();
  if (!done) return;
  if (!done.changed) return trouble(done.said || "nothing was changed", true);
  release = { ...release, newer: false };
  drawDaemon();
  const again = await ask({
    title: `narsil ${done.version} is installed`,
    text: "The daemon is running it already. This window is the old narsil until it is opened again.",
    yes: "Open it again",
    no: "Later",
  });
  if (again) call("reopen");
}

$("daemon").onclick = (e) => {
  if (renewing) return;
  const d = daemon;
  const items = [
    { note: !d ? "The daemon" : d.up ? `Daemon · narsil ${d.version} · up ${lasted(d.uptime)}${d.working ? ` · ${d.working} at work` : ""}` : `The daemon is not answering` },
    d?.stale && { note: d.stale, warn: true },
    null,
    { label: d?.up === false ? "Start the daemon" : "Restart the daemon", run: restartDaemon },
    release?.newer ? { label: `Update to ${release.latest}…`, run: updateNarsil } : { label: "Check for updates", run: () => checkRelease(true) },
  ].filter((it) => it !== undefined && it !== false);
  menu(e, items);
};
$("update").onclick = updateNarsil;

(async () => {
  const start = await call("boot");
  if (!start) return;
  cwd = start.cwd;
  mac = start.mac;
  document.body.classList.toggle("mac", mac);
  setSide(kept.get("side", true));
  version = start.version;
  drawDaemon();
  $("where").textContent = cwd;
  const hint = $("hint");
  hint.append(el("kbd", "", "/"), document.createTextNode(" or "), el("kbd", "", mac ? "⌘K" : "Ctrl+K"), document.createTextNode(" for everything narsil can do"));
  commands = start.commands;
  sections = start.sections;
  // How things stand, known before the bar is first called up.
  invoke("bar", {}).then((info) => (bar.info = info), () => {});
  themes = start.themes;
  keepTheme(start.theme);
  const level = kept.get("zoom", 1);
  if (level !== 1) call("zoom", { level });
  // The tabs of last time, less the sessions that are no more; the one opened now is among them.
  const known = new Set(start.sessions.map((s) => s.id));
  const first = start.talk?.session?.id;
  tabs = tabs.filter((id) => known.has(id) || id === first);
  if (first && !tabs.includes(first)) tabs.unshift(first);
  // Opened on nothing, the new session is a tab of its own after those of last time.
  if (!first && tabs.length) {
    tabs.push(null);
    tabAt = tabs.length - 1;
  }
  sessions(start.sessions);
  if (start.talk) patch(start.talk);
  else $("empty").hidden = false;
  readPanel();
  readVault();
  grow();
  // A daemon older than this window is said to be: it does nothing new until it is restarted.
  readDaemon().then(sayStale);
  setInterval(readDaemon, 20000);
  // A phone that comes, goes or moves to another session is shown within a few seconds.
  setInterval(() => !renewing && readDaemon(), 4000);
  $("phone").onclick = () => run("/phone");
  // Whether there is a newer narsil: asked once the window is up, and a few times a day after.
  if (start.checks) {
    setTimeout(() => checkRelease(false), 4000);
    setInterval(() => checkRelease(false), 6 * 3600 * 1000);
  }
  // Not set up yet: that comes before anything else can be done here.
  if (start.setup) welcome(start.setup);
  for (const typed of (start.demo || "").split(";;").map((t) => t.trim()).filter(Boolean)) await run(typed);
})();
