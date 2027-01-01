// The first opening: a page over the whole window that asks what `narsil setup`
// asks, when narsil is not set up. /setup opens it again on a narsil that is: what
// was answered then is what it offers, and it can be left. What there is to ask and what comes of the
// answers is src/desktop/welcome.rs; this file holds the answers until the last
// of them, and nothing is written down before that.
//
// (Read before app.js, whose `el`, `$` and `invoke` it uses once it is called.)

const WELCOME = [
  { name: "Backend", draw: welcomeBackend },
  { name: "Connect", draw: welcomeConnect },
  { name: "Model", draw: welcomeModel },
  { name: "Preferences", draw: welcomePreferences },
  { name: "Check", draw: welcomeCheck },
];

// The most models listed at once: a few letters find the rest.
const WELCOME_SHOWN = 100;

let w = null;

function welcome(questions) {
  w = {
    q: questions,
    step: 0,
    // Counts what is asked of narsil: an answer that comes after the page has moved on is dropped.
    asked: 0,
    busy: false,
    local: null,
    // What the backend said of itself, and the answers it said it to.
    reached: null,
    next: null,
    skip: null,
    // Asked again, it starts from what narsil is set up with. (The key is never sent here:
    // one that is kept is used unless another is typed.)
    a: {
      provider: questions.provider || "",
      base_url: questions.base_url || "",
      key: "",
      copy_key: true,
      model: questions.model || "",
      window: 0,
      mode: questions.mode,
      sudo: questions.sudo,
      vault: questions.vault,
    },
    ownKey: false,
  };
  // A sheet that was open is not left behind the page.
  if (questions.again) shut();
  for (const part of ["side", "panel"]) $(part).inert = true;
  document.querySelector("main").inert = true;
  $("welcome").hidden = false;
  welcomeGo(0);
  welcomeLocal();
}

const welcomeChosen = () => w.q.backends.find((b) => b.key === w.a.provider);

function welcomeGo(step) {
  w.step = step;
  w.asked += 1;
  w.next = w.skip = null;
  $("welcome-steps").replaceChildren(
    ...WELCOME.map((s, i) => {
      const item = el("li", i < step ? "done" : i === step ? "on" : "", s.name);
      if (i === step) item.setAttribute("aria-current", "step");
      return item;
    }),
  );
  // Asked again, the page can be left from its first step; the first time there is nowhere to go.
  $("welcome-back").hidden = step === 0 && !w.q.again;
  $("welcome-back").textContent = step === 0 ? "Cancel" : "Back";
  welcomeBusy("");
  welcomeWrong("");
  $("welcome-body").replaceChildren();
  $("welcome-body").scrollTop = 0;
  WELCOME[step].draw($("welcome-body"));
  // Where the answer goes; failing that the heading, so that a screen reader says where it is.
  ($("welcome-body").querySelector("[data-first]") || $("welcome-title")).focus();
}

function welcomeSay(title, text, next) {
  $("welcome-title").textContent = title;
  $("welcome-text").textContent = text;
  $("welcome-next").textContent = next || "Continue";
}

function welcomeWrong(text) {
  $("welcome-wrong").textContent = text;
  $("welcome-wrong").hidden = !text;
}

// Something is being waited for, and what: the buttons that go forward wait with it.
function welcomeBusy(what) {
  w.busy = !!what;
  $("welcome-note").textContent = what;
  $("welcome-note").classList.toggle("busy", !!what);
  welcomeReady();
}

function welcomeReady() {
  $("welcome-next").disabled = w.busy || !w.next;
  $("welcome-skip").hidden = !w.skip || w.busy;
  if (w.skip) $("welcome-skip").textContent = w.skip.label;
}

// Ask narsil for something. `then` has the answer and `wrong` the reason there is none,
// unless the page has gone somewhere else by then.
async function welcomeAsk(what, name, args, then, wrong) {
  const mine = (w.asked += 1);
  const here = w;
  welcomeWrong("");
  welcomeBusy(what);
  let came, why;
  try {
    came = await invoke(name, args);
  } catch (e) {
    why = String(e);
  }
  if (w !== here || w.asked !== mine) return;
  welcomeBusy("");
  if (why === undefined) then(came);
  else if (wrong) wrong(why);
  else welcomeWrong(why);
}

// ---- what the steps are made of -------------------------------------------------

function welcomeField(label, field, help) {
  const box = el("label", "w-field");
  box.append(el("span", "w-label", label), field);
  if (help) box.appendChild(el("span", "w-help", help));
  return box;
}

function welcomeInput(value, onInput, more) {
  const input = el("input");
  Object.assign(input, { type: "text", spellcheck: false, autocomplete: "off", value }, more);
  input.oninput = () => {
    onInput(input.value);
    welcomeWrong("");
    welcomeReady();
  };
  return input;
}

// One of several: a real radio button under each, so the arrows and a screen reader find them.
function welcomeRadios(group, label, items, chosen, onPick, cls) {
  const box = el("div", cls || "w-cards");
  box.setAttribute("role", "radiogroup");
  box.setAttribute("aria-label", label);
  items.forEach((it, i) => {
    const card = el("label", "w-card");
    const input = el("input");
    Object.assign(input, { type: "radio", name: group, value: it.value, checked: it.value === chosen });
    if (input.checked || (i === 0 && !items.some((o) => o.value === chosen))) input.dataset.first = "";
    input.onchange = () => {
      onPick(it.value);
      welcomeWrong("");
      welcomeReady();
    };
    const words = el("span", "w-words");
    words.appendChild(el("b", "", it.name));
    if (it.about) words.appendChild(el("span", "", it.about));
    card.append(input, words);
    if (it.badge) card.appendChild(el("i", "w-badge", it.badge));
    box.appendChild(card);
  });
  return box;
}

function welcomeSwitch(name, help, on, onChange) {
  const row = el("div", "w-switch");
  const words = el("div", "w-words");
  words.append(el("b", "", name), el("span", "", help));
  const field = el("button", "switch");
  field.type = "button";
  field.setAttribute("role", "switch");
  field.setAttribute("aria-label", name);
  field.setAttribute("aria-checked", String(on));
  field.onclick = () => {
    const now = field.getAttribute("aria-checked") !== "true";
    field.setAttribute("aria-checked", String(now));
    onChange(now);
  };
  row.append(words, field);
  return row;
}

// ---- 1: the backend ---------------------------------------------------------------

function welcomeBackend(body) {
  if (w.q.again) welcomeSay("Set narsil up again", "Choose where its model comes from. Nothing changes until the last step.");
  else welcomeSay("Welcome to narsil", "Choose where its model comes from. Others can be added later.");
  const items = w.q.backends.map((b) => ({
    value: b.key,
    name: b.name,
    about: b.about,
    badge: b.in_env ? "Key found" : b.kept ? "Key saved" : b.key === "local" && w.local?.length ? "Running" : "",
  }));
  const pick = (key) => {
    if (key === w.a.provider) return;
    // Another backend: what was said of the last one is not said of it.
    Object.assign(w.a, { provider: key, base_url: "", key: "", copy_key: true, model: "", window: 0 });
    w.ownKey = false;
    w.reached = null;
    w.next = () => welcomeGo(1);
  };
  body.appendChild(welcomeRadios("w-backend", "Backend", items, w.a.provider, pick));
  if (w.a.provider) w.next = () => welcomeGo(1);
  welcomeReady();
}

// Which model servers are answering on this machine: asked as the page opens, and again when asked to.
async function welcomeLocal() {
  const here = w;
  const found = await invoke("setup_local").catch(() => []);
  if (w !== here) return;
  w.local = found;
  if (w.step === 0 && found.length) {
    const card = $("welcome-body").querySelector('input[value="local"]')?.closest(".w-card");
    if (card && !card.querySelector(".w-badge")) card.appendChild(el("i", "w-badge", "Running"));
  }
}

// ---- 2: how to reach it -------------------------------------------------------------

function welcomeConnect(body) {
  const b = welcomeChosen();
  if (b.key === "local") welcomeServer(body);
  else if (b.key === "custom") {
    welcomeSay("Connect to your endpoint", "It has to speak OpenAI-style chat completions.");
    const url = welcomeInput(w.a.base_url, (v) => (w.a.base_url = v), { placeholder: "https://llm.example.org/v1", inputMode: "url" });
    url.dataset.first = "";
    body.append(welcomeField("Base URL", url, "Most end in /v1."), welcomeKey("API key (if it needs one)"));
  } else if (b.in_env) {
    welcomeSay(`Connect to ${b.name}`, `narsil found ${b.env} in your environment.`);
    const own = el("div");
    const draw = () => {
      if (w.ownKey) own.replaceChildren(welcomeKey("API key", b));
      else {
        own.replaceChildren(
          welcomeSwitch("Keep a copy for the daemon", "Saved in credentials.toml, readable only by you. Needed when narsil starts at login, where your shell's variables are not set.", w.a.copy_key, (on) => (w.a.copy_key = on)),
        );
      }
    };
    body.append(
      welcomeRadios(
        "w-key",
        "Which key",
        [
          { value: "env", name: `Use ${b.env}`, about: "The key that is already there" },
          { value: "own", name: "Enter another key", about: "Used in place of that one" },
        ],
        w.ownKey ? "own" : "env",
        (v) => {
          w.ownKey = v === "own";
          if (!w.ownKey) w.a.key = "";
          draw();
        },
      ),
      own,
    );
    draw();
  } else {
    welcomeSay(`Connect to ${b.name}`, b.kept ? "A key for it is saved already. Enter one only to replace it." : "Your key goes to this backend and nowhere else.");
    const key = welcomeKey("API key", b);
    key.querySelector("input").dataset.first = "";
    body.appendChild(key);
  }
  w.next = welcomeReach;
  welcomeReady();
}

function welcomeKey(label, b) {
  const box = el("div");
  const kept = welcomeChosen().kept && !(welcomeChosen().in_env && w.ownKey);
  const input = welcomeInput(w.a.key, (v) => (w.a.key = v), { type: "password", placeholder: kept ? "Leave empty to keep the saved key" : "Paste the key" });
  const eye = el("button", "w-eye", "Show");
  eye.type = "button";
  eye.setAttribute("aria-pressed", "false");
  eye.onclick = () => {
    const hidden = input.type === "password";
    input.type = hidden ? "text" : "password";
    eye.textContent = hidden ? "Hide" : "Show";
    eye.setAttribute("aria-pressed", String(hidden));
  };
  const line = el("span", "w-line");
  line.append(input, eye);
  const field = welcomeField(label, line, "Saved in credentials.toml, readable only by you.");
  // The label is the field's; a button inside it would be named by it too.
  input.setAttribute("aria-label", label);
  box.appendChild(field);
  if (b?.keys_at) {
    const link = el("a", "w-link", `Get a key from ${b.name}`);
    link.href = b.keys_at;
    box.appendChild(link);
  }
  return box;
}

function welcomeServer(body) {
  welcomeSay("Connect to your server", "Start it first if it is not running. No key is needed.");
  const url = welcomeInput(w.a.base_url, (v) => {
    w.a.base_url = v;
    for (const r of body.querySelectorAll('input[type="radio"]')) r.checked = r.value === v;
  }, { placeholder: welcomeChosen().base_url, inputMode: "url" });
  const found = el("div");
  const draw = () => {
    const again = el("button", "plain", "Look again");
    again.type = "button";
    again.onclick = () => welcomeAsk("Looking…", "setup_local", {}, (list) => {
      w.local = list;
      draw();
    });
    if (!w.local?.length) {
      const none = el("div", "w-none");
      none.append(el("span", "", "No server was found on the usual ports of this machine."), again);
      found.replaceChildren(none);
      return;
    }
    if (!w.a.base_url) url.value = w.a.base_url = w.local[0].base_url;
    const items = w.local.map((s) => ({ value: s.base_url, name: s.name, about: s.base_url, badge: `${s.models} model${s.models === 1 ? "" : "s"}` }));
    found.replaceChildren(welcomeRadios("w-server", "Servers found", items, w.a.base_url, (v) => (url.value = w.a.base_url = v)));
  };
  draw();
  url.dataset.first = "";
  body.append(found, welcomeField("Address", url, "Another machine's works too, such as http://10.0.0.5:8080/v1."));
}

// Go and see whether the backend answers: its list of models says that the address and the key are right.
function welcomeReach() {
  const b = welcomeChosen();
  const wrong = (text) => {
    welcomeWrong(text);
    // To what is likeliest wrong: the key where there is one, and in sight, over what was just said of it.
    const url = $("welcome-body").querySelector('input[inputmode="url"]');
    const field = url && !url.value.trim() ? url : $("welcome-body").querySelector('input[type="password"]') || url;
    field?.focus();
    field?.scrollIntoView({ block: "nearest" });
  };
  if (b.key === "local" && !w.a.base_url.trim()) w.a.base_url = b.base_url;
  if (b.key === "custom" && !w.a.base_url.trim()) return wrong("Enter the endpoint's base URL.");
  // No key typed will do where there is one already: in the environment, or kept from before.
  if (b.needs_key && !w.a.key.trim() && (b.in_env ? w.ownKey : !b.kept)) return wrong("Enter an API key to go on.");
  const to = JSON.stringify([w.a.provider, w.a.base_url, w.a.key]);
  if (w.reached?.to === to) return welcomeGo(2);
  welcomeAsk(
    `Reaching ${b.key === "local" || b.key === "custom" ? "the server" : b.name}…`,
    "setup_models",
    { answers: w.a },
    (r) => {
      w.reached = { ...r, to };
      if (!r.models.includes(w.a.model)) w.a.model = r.suggested;
      w.a.window = r.window || 0;
      welcomeGo(2);
    },
    (why) => {
      wrong(`${b.key === "local" || b.key === "custom" ? "The server" : b.name} could not be used: ${why}`);
      // An endpoint may keep no list and still answer. The last step finds out.
      w.skip = {
        label: "Continue anyway",
        run: () => {
          w.reached = { models: [], to: "", window: null };
          welcomeGo(2);
        },
      };
      welcomeReady();
    },
  );
}

// ---- 3: the model ---------------------------------------------------------------------

function welcomeModel(body) {
  const { models, window: known } = w.reached;
  const b = welcomeChosen();
  welcomeSay("Choose a model", models.length ? "New sessions start with it. /model changes it at any time." : "The backend gave no list of its models, so type the model's id.");
  const can = () => {
    w.next = w.a.model.trim() ? () => welcomeGo(3) : null;
    welcomeReady();
  };
  if (models.length) {
    const list = el("div");
    const find = welcomeInput("", () => draw(), { type: "search", placeholder: models.length > 1 ? `Search ${models.length} models, or type an id` : "Type another id", ariaLabel: "Search models" });
    find.dataset.first = "";
    const draw = () => {
      const typed = find.value.trim();
      const words = typed.toLowerCase().split(/\s+/).filter(Boolean);
      const hits = models.filter((m) => words.every((x) => m.toLowerCase().includes(x)));
      // The one that is chosen is first, so that it is seen to be.
      if (!typed && hits.includes(w.a.model)) hits.unshift(...hits.splice(hits.indexOf(w.a.model), 1));
      const items = hits.slice(0, WELCOME_SHOWN).map((m) => ({ value: m, name: m }));
      if (typed && !/\s/.test(typed) && !models.includes(typed)) items.push({ value: typed, name: typed, badge: "Use this id" });
      list.replaceChildren(
        items.length ? welcomeRadios("w-model", "Models", items, w.a.model, (m) => { w.a.model = m; can(); }, "w-list") : el("p", "w-help", "No model has those words in its name."),
      );
      if (hits.length > WELCOME_SHOWN) list.appendChild(el("p", "w-help", `${hits.length - WELCOME_SHOWN} more: type to narrow them down.`));
      // The search box has the keys, not the row that is chosen.
      for (const r of list.querySelectorAll("[data-first]")) delete r.dataset.first;
    };
    draw();
    // Down goes from the search into the list.
    find.onkeydown = (e) => {
      const shown = [...list.querySelectorAll("input")];
      if (e.key === "Enter" && find.value.trim() && shown.length && !shown.some((r) => r.checked)) {
        // What was typed is about another model than the one chosen: Enter takes it, and does not
        // go on with the one that is out of sight.
        e.preventDefault();
        shown[0].click();
        find.focus();
        return;
      }
      if (e.key !== "ArrowDown") return;
      e.preventDefault();
      (list.querySelector("input:checked") || list.querySelector("input"))?.focus();
    };
    body.append(find, list);
  } else {
    const id = welcomeInput(w.a.model, (v) => { w.a.model = v; can(); }, { placeholder: "model-id" });
    id.dataset.first = "";
    body.appendChild(welcomeField("Model id", id));
  }
  if (b.key === "local") {
    if (known) body.appendChild(el("p", "w-help", `The server gives it a context window of ${known.toLocaleString()} tokens.`));
    else {
      if (!w.a.window) w.a.window = 32768;
      const size = welcomeInput(String(w.a.window), (v) => (w.a.window = Math.max(0, parseInt(v.replace(/\D/g, ""), 10) || 0)), { inputMode: "numeric" });
      size.className = "w-short";
      body.appendChild(welcomeField("Context window, in tokens", size, "The server did not say. narsil summarises a long conversation before it reaches this size."));
    }
  }
  can();
}

// ---- 4: how it works with you -----------------------------------------------------------

function welcomePreferences(body) {
  welcomeSay("How should it work?", "All of this is in /config afterwards.");
  body.appendChild(
    welcomeRadios(
      "w-mode",
      "Permissions",
      [
        { value: "ask", name: "Ask me first", about: "Confirm shell commands and file writes in chats. Goals still run unattended." },
        { value: "auto", name: "Never ask", about: "Commands and writes go ahead without confirmation." },
      ],
      w.a.mode === "auto" ? "auto" : "ask",
      (v) => (w.a.mode = v),
    ),
  );
  body.appendChild(
    welcomeSwitch("Allow sudo", "The agent has no way to type a password, so this only works where sudo asks for none. Running narsil setup in a terminal can arrange that.", w.a.sudo, (on) => (w.a.sudo = on)),
  );

  const vault = el("select");
  const draw = () => {
    const known = w.q.vaults;
    const own = w.a.vault && !known.some((v) => v.path === w.a.vault) ? [{ path: w.a.vault, there: true }] : [];
    vault.replaceChildren(
      ...[{ path: "", label: "None" }, ...own, ...known].map((v) => {
        const o = el("option", "", v.label || `${v.path}${v.there ? "" : " (not reachable right now)"}`);
        o.value = v.path;
        return o;
      }),
    );
    vault.value = w.a.vault;
  };
  vault.onchange = () => (w.a.vault = vault.value);
  draw();
  const choose = el("button", "plain", "Choose folder…");
  choose.type = "button";
  choose.onclick = async () => {
    const here = w;
    const path = await invoke("setup_folder", { from: w.a.vault }).catch((e) => welcomeWrong(String(e)));
    if (!path || w !== here) return;
    w.a.vault = path;
    draw();
  };
  const line = el("span", "w-line");
  line.append(vault, choose);
  vault.setAttribute("aria-label", "Obsidian vault");
  body.appendChild(welcomeField("Obsidian vault", line, `The agent can search, read and write the notes in it, and narsil keeps its memory there, in a ${w.q.folder} folder.`));
  w.next = () => welcomeGo(4);
  welcomeReady();
}

// ---- 5: does it answer --------------------------------------------------------------------

function welcomeCheck(body) {
  const b = welcomeChosen();
  welcomeSay("One last check", "narsil asks the model for a word, then saves your setup.", "Start using narsil");
  const light = el("div", "w-check");
  light.setAttribute("role", "status");
  const facts = el("dl", "w-facts");
  const fact = (name, value) => facts.append(el("dt", "", name), el("dd", "", value));
  fact("Backend", b.key === "local" || b.key === "custom" ? `${b.name} · ${w.reached.base_url || w.a.base_url}` : b.name);
  fact("Model", w.a.model.trim());
  fact("Permissions", `${w.a.mode === "auto" ? "Never ask" : "Ask me first"} · sudo ${w.a.sudo ? "allowed" : "refused"}`);
  fact("Obsidian vault", w.a.vault || "None");
  fact("Saved in", w.q.config);
  body.append(light, facts);
  const tell = (cls, text) => {
    light.className = `w-check ${cls}`;
    light.replaceChildren(el("i", "stat"), el("span", "", text));
  };
  const save = () =>
    welcomeAsk("Saving…", "setup_keep", { answers: w.a }, (r) => {
      welcomeDone(r.trouble ? `Saved, but the daemon did not start: ${r.trouble}` : `narsil is ready, with ${r.model}`, !r.trouble);
    });
  const attempt = () => {
    w.next = w.skip = null;
    $("welcome-next").textContent = "Start using narsil";
    tell("busy", `Waiting for ${w.a.model.trim()} to answer…`);
    welcomeAsk(
      "Checking…",
      "setup_try",
      { answers: w.a },
      (said) => {
        if (said === null) {
          tell("bad", "No answer in two minutes. A local server may still be loading the model.");
          return failed();
        }
        tell("good", said ? `It answered: “${said}”` : "It answered.");
        w.next = save;
        welcomeReady();
        $("welcome-next").focus();
      },
      (why) => {
        tell("bad", why);
        failed();
      },
    );
  };
  // The answers can be gone back to, tried again as they are, or kept all the same.
  const failed = () => {
    $("welcome-next").textContent = "Try again";
    w.next = attempt;
    w.skip = { label: "Save anyway", run: save };
    welcomeReady();
  };
  attempt();
}

// ---- done -----------------------------------------------------------------------------------

function welcomeDone(text, well) {
  const again = w.q.again;
  welcomeShut();
  trouble(text, well, well ? 5000 : 12000);
  invoke("bar", {}).then((info) => (bar.info = info), () => {});
  readVault();
  readDaemon();
  // The daemon was started again under a window that was in use: its sessions are read afresh.
  if (again) refresh();
}

// Take the page away, whether it was answered or left.
function welcomeShut() {
  // The key typed is not kept by the page any longer than it was needed.
  w = null;
  $("welcome-body").replaceChildren();
  $("welcome").hidden = true;
  for (const part of ["side", "panel"]) $(part).inert = false;
  document.querySelector("main").inert = false;
  $("input").focus();
}

// Leave a page that was asked for again: narsil stays as it was set up.
function welcomeLeave() {
  if (!w?.q.again || w.busy) return;
  welcomeShut();
  trouble("Setup was left: nothing was changed", true);
}

const welcomePart = (id) => document.getElementById(id);
welcomePart("welcome-form").addEventListener("submit", (e) => {
  e.preventDefault();
  if (w && !w.busy) w.next?.();
});
welcomePart("welcome-back").onclick = () => {
  if (!w) return;
  if (w.step > 0) welcomeGo(w.step - 1);
  else welcomeLeave();
};
welcomePart("welcome-skip").onclick = () => w?.skip?.run();

// `narsil setup` may have been run in a terminal since: then there is nothing left to ask.
window.addEventListener("focus", async () => {
  const here = w;
  // (Asked for again, it is there to change a narsil that is set up.)
  if (!here || here.busy || here.q.again) return;
  const q = await invoke("setup_questions").catch(() => here.q);
  if (q === null && w === here && !here.busy) welcomeDone("narsil has been set up", true);
});

// The window's own keys mean nothing until it is set up. Those that draw it larger or smaller still do.
document.addEventListener(
  "keydown",
  (e) => {
    if (!w) return;
    if ((e.metaKey || e.ctrlKey) && ["=", "+", "-", "0"].includes(e.key)) return;
    if (!$("welcome").contains(e.target)) e.stopPropagation();
  },
  true,
);
welcomePart("welcome").addEventListener("keydown", (e) => {
  if (e.key === "Escape") welcomeLeave();
  if (!((e.metaKey || e.ctrlKey) && ["=", "+", "-", "0"].includes(e.key))) e.stopPropagation();
});
