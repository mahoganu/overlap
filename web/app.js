"use strict";
// overlap browser app. The protocol runs in WebAssembly (crates/web); this file is the UI, the
// mailbox client (fetch), and a worker pool. Nothing is stored: closing the tab forgets everything.

(async () => {
  const app = document.getElementById("app");
  const h = (tag, attrs = {}, ...kids) => {
    const e = document.createElement(tag);
    for (const [k, v] of Object.entries(attrs)) {
      if (k.startsWith("on")) e.addEventListener(k.slice(2), v);
      else if (v === true) e.setAttribute(k, "");
      else if (v !== false && v != null) e.setAttribute(k, v);
    }
    for (const c of kids.flat()) if (c != null && c !== false) e.append(c instanceof Node ? c : String(c));
    return e;
  };
  const show = (...nodes) => app.replaceChildren(...nodes);
  const errorBox = (e) => h("div", { class: "err", role: "alert" }, String(e && e.message ? e.message : e));
  const nowSecs = () => Math.floor(Date.now() / 1000);

  const FIELDS = ["first", "middle", "last", "dob", "ssn", "zip", "sex", "email", "phone"];
  const LABELS = {
    first: "First name", middle: "Middle name", last: "Last name", dob: "Date of birth", ssn: "SSN",
    zip: "ZIP code", sex: "Sex", email: "Email", phone: "Phone",
  };
  const PRESETS = [["ssn"], ["last", "first", "dob"], ["first", "dob", "zip"], ["last", "dob", "zip"],
    ["email"], ["phone"], ["last", "first", "dob", "zip"]];
  const keyLabel = (k) => k.map((f) => LABELS[f]).join(" + ");

  // WebAssembly: compile once, share the module with workers.
  let W, pool;
  try {
    const bytes = Uint8Array.from(atob(self.OVERLAP_WASM), (c) => c.charCodeAt(0));
    const module = await WebAssembly.compile(bytes);
    await wasm_bindgen({ module_or_path: module });
    W = wasm_bindgen;
    pool = await makePool(module);
  } catch (e) {
    show(errorBox("This browser could not start the app: " + e));
    return;
  }

  function workerMain() {
    let ready;
    self.onmessage = async (e) => {
      const d = e.data;
      if (d.module) {
        ready = wasm_bindgen({ module_or_path: d.module });
        return;
      }
      try {
        await ready;
        const out = wasm_bindgen.run_op(d.req);
        self.postMessage({ id: d.id, out }, [out.buffer]);
      } catch (err) {
        self.postMessage({ id: d.id, error: String((err && err.message) || err) });
      }
    };
  }

  async function makePool(module) {
    const serial = { threads: 1, run: (bytes) => Promise.resolve(W.run_op(bytes)) };
    const n = Math.max(1, Math.min(8, (navigator.hardwareConcurrency || 2) - 1));
    let workers = [];
    try {
      const src = self.OVERLAP_GLUE + "\n;(" + workerMain.toString() + ")();";
      const url = URL.createObjectURL(new Blob([src], { type: "text/javascript" }));
      for (let i = 0; i < n; i++) {
        const w = new Worker(url);
        w.postMessage({ module });
        workers.push(w);
      }
    } catch {
      return serial;
    }
    const pending = new Map();
    let seq = 0, next = 0;
    for (const w of workers) {
      w.onmessage = (e) => {
        const { id, out, error } = e.data;
        const p = pending.get(id);
        if (!p) return;
        pending.delete(id);
        error ? p.reject(new Error(error)) : p.resolve(out);
      };
      w.onerror = (e) => {
        e.preventDefault();
        for (const p of pending.values()) p.reject(new Error("a worker failed"));
        pending.clear();
      };
    }
    const p = {
      threads: workers.length,
      run(bytes) {
        const id = seq++;
        const w = workers[next++ % workers.length];
        return new Promise((resolve, reject) => {
          pending.set(id, { resolve, reject });
          w.postMessage({ id, req: bytes }, [bytes.buffer]);
        });
      },
    };
    // Some browsers refuse workers on pages opened from disk; fall back to this thread.
    try {
      await Promise.race([p.run(W.probe_request()), new Promise((_, r) => setTimeout(() => r(new Error("timeout")), 5000))]);
      return p;
    } catch {
      workers.forEach((w) => w.terminate());
      return serial;
    }
  }

  function mailboxOk(url) {
    return /^https:\/\/[^/\s]+/.test(url) || /^http:\/\/(localhost|127\.0\.0\.1)(:\d+)?(\/|$)/.test(url);
  }

  function makeHost(base, onStatus, abort) {
    const root = base.replace(/\/+$/, "");
    const url = (box, name = "") => `${root}/v1/${box}/${name}`;
    const opts = { credentials: "omit", cache: "no-store", referrerPolicy: "no-referrer" };
    const fail = async (r) => {
      throw new Error(`the mailbox server answered ${r.status}`);
    };
    return {
      async put(box, name, data) {
        const r = await fetch(url(box, name), { ...opts, method: "PUT", body: data });
        if (r.status !== 204) await fail(r);
      },
      async get(box, name, waitMs) {
        const r = await fetch(`${url(box, name)}?wait=${Math.floor(waitMs / 1000)}`, opts);
        if (r.status === 404) return null;
        if (!r.ok) await fail(r);
        return new Uint8Array(await r.arrayBuffer());
      },
      async del(box, name) {
        const r = await fetch(url(box, name), { ...opts, method: "DELETE" });
        if (r.status !== 204 && r.status !== 404) await fail(r);
      },
      async list(box, prefix) {
        const r = await fetch(`${url(box)}?prefix=${encodeURIComponent(prefix)}`, opts);
        if (!r.ok) await fail(r);
        return r.json();
      },
      sleep: (ms) => new Promise((r) => setTimeout(r, ms)),
      now: () => Date.now(),
      status: onStatus,
      aborted: () => abort.stopped,
      run: (bytes) => pool.run(bytes),
      threads: pool.threads,
    };
  }

  function pickFile(onLoad) {
    const status = h("span", { class: "muted" });
    const input = h("input", {
      type: "file", accept: ".csv,.tsv,.txt,text/csv",
      onchange: async () => {
        const f = input.files[0];
        if (!f) return;
        try {
          const text = await f.text();
          const info = JSON.parse(W.read_csv_header(text));
          status.textContent = `${f.name}: ${info.rows.toLocaleString()} rows, ${info.header.length} columns`;
          onLoad({ name: f.name, text, ...info });
        } catch (e) {
          status.replaceChildren(errorBox(e));
        }
      },
    });
    return h("div", { class: "row" }, input, status);
  }

  function fieldMapping(file, fields, onChange) {
    const map = {};
    const grid = h("div", { class: "grid" });
    for (const f of fields) {
      const sel = h("select", { onchange: () => { map[f] = sel.value || undefined; onChange(map); } },
        h("option", { value: "" }, "(not in my file)"),
        file.header.map((c) => h("option", { value: c, selected: file.guess[f] === c }, c)));
      if (file.guess[f]) map[f] = file.guess[f];
      grid.append(h("label", {}, LABELS[f], sel));
    }
    queueMicrotask(() => onChange(map));
    return grid;
  }

  function home() {
    show(h("div", { class: "choices" },
      h("button", { class: "primary", onclick: createScreen }, "Create an invitation",
        h("div", { class: "muted" }, "Choose your file and what to match on, then send the invitation to your partner.")),
      h("button", { onclick: acceptScreen }, "Accept an invitation",
        h("div", { class: "muted" }, "Paste the invitation your partner sent you."))));
  }

  function createScreen() {
    const st = { file: null, map: {}, keys: [], mode: "match", send: new Set() };
    const fileSec = h("section", {}, h("h2", {}, "1. Your file"), pickFile((f) => { st.file = f; renderMap(); }));
    const mapSec = h("section", { hidden: true });
    const keySec = h("section", { hidden: true });
    const sendSec = h("section", { hidden: true });
    const purpose = h("textarea", { placeholder: "Why this exchange happens; your partner sees this before agreeing." });
    const partnerSends = h("input", { type: "text", class: "wide", placeholder: "e.g. enrolled_date, case_manager" });
    const mailbox = h("input", { type: "url", placeholder: "https://mailbox.example.org" });
    const hours = h("select", {}, [24, 72, 168].map((n) => h("option", { value: n, selected: n === 72 }, `${n / 24} day${n > 24 ? "s" : ""}`)));
    const msg = h("div");
    const go = h("button", { class: "primary", onclick: create }, "Create invitation and wait for your partner");
    const finalSec = h("section", { hidden: true }, h("h2", {}, "4. Purpose and meeting place"), purpose,
      h("label", {}, "Mailbox server", mailbox),
      h("p", { class: "muted" }, "Both sides connect here. It relays encrypted messages and sees only their sizes and timing."),
      h("label", {}, "Invitation valid for ", hours), msg, go);

    function renderMap() {
      mapSec.hidden = false;
      mapSec.replaceChildren(h("h2", {}, "2. Which of your columns hold these?"),
        fieldMapping(st.file, FIELDS, (m) => { st.map = m; renderKeys(); renderSend(); }));
      finalSec.hidden = false;
    }

    function renderKeys() {
      keySec.hidden = false;
      const mapped = (k) => k.every((f) => st.map[f]);
      st.keys = st.keys.filter(mapped);
      const box = h("div");
      for (const k of PRESETS) {
        const s = JSON.parse(W.key_strength(JSON.stringify(k)));
        const ok = mapped(k) && !s.weak;
        const cb = h("input", { type: "checkbox", disabled: !ok, checked: ok && st.keys.some((x) => x.join() === k.join()),
          onchange: () => { st.keys = cb.checked ? [...st.keys, k] : st.keys.filter((x) => x.join() !== k.join()); order.textContent = summary(); } });
        box.append(h("label", {}, cb, " ", keyLabel(k),
          !mapped(k) ? h("span", { class: "muted" }, "  (needs columns you have not mapped)") : null,
          s.weak ? h("span", { class: "weak" }, `  (weak: ${s.reason})`) : null));
      }
      if (!st.keys.length) st.keys = PRESETS.filter((k) => mapped(k) && !JSON.parse(W.key_strength(JSON.stringify(k))).weak).slice(0, 3);
      for (const [i, cb] of [...box.querySelectorAll("input")].entries()) cb.checked = st.keys.some((x) => x.join() === PRESETS[i].join());
      const order = h("p", { class: "muted" });
      const summary = () => st.keys.length ? "Tried in this order; the first key that matches wins: " + st.keys.map(keyLabel).join(" → ") : "Choose at least one key.";
      order.textContent = summary();
      const mode = h("select", { onchange: () => { st.mode = mode.value; renderSend(); } },
        h("option", { value: "match", selected: st.mode === "match" }, "Match records and swap agreed columns"),
        h("option", { value: "count", selected: st.mode === "count" }, "Only count how many people we share (first key only)"));
      keySec.replaceChildren(h("h2", {}, "3. Match on"), box, order, h("label", {}, "What you learn: ", mode));
    }

    function renderSend() {
      sendSec.hidden = st.mode === "count";
      const used = new Set(Object.values(st.map));
      const grid = h("div", { class: "grid" });
      for (const c of st.file.header.filter((c) => !used.has(c))) {
        const cb = h("input", { type: "checkbox", checked: st.send.has(c), onchange: () => cb.checked ? st.send.add(c) : st.send.delete(c) });
        grid.append(h("label", {}, c, cb));
      }
      for (const c of [...st.send]) if (used.has(c)) st.send.delete(c);
      sendSec.replaceChildren(h("h2", {}, "Columns to swap (matched people only)"),
        h("p", { class: "muted" }, "You send:"), grid,
        h("p", { class: "muted" }, "Your partner sends (their column names, comma separated):"), partnerSends);
      sendSec.hidden = st.mode === "count";
    }

    function create() {
      msg.replaceChildren();
      try {
        if (!st.keys.length) throw new Error("Choose at least one key to match on.");
        if (!mailboxOk(mailbox.value.trim())) throw new Error("Give a mailbox server address starting with https://.");
        const count = st.mode === "count";
        const keys = count ? st.keys.slice(0, 1) : st.keys;
        const fields = [...new Set(keys.flat())];
        const terms = {
          v: 1, purpose: purpose.value.trim(), mode: st.mode, keys,
          send: {
            inviter: count ? [] : [...st.send],
            acceptor: count ? [] : partnerSends.value.split(",").map((s) => s.trim()).filter(Boolean),
          },
          minBucket: 1024, minIntervalHours: 0, allowWeakKeys: false,
        };
        const inv = JSON.parse(W.make_invitation(JSON.stringify(terms), mailbox.value.trim(), nowSecs(), Number(hours.value)));
        const columns = { fields: Object.fromEntries(fields.map((f) => [f, st.map[f]])), send: Object.fromEntries(terms.send.inviter.map((c) => [c, c])) };
        runScreen({ role: "inviter", terms, columns, secret: inv.secret, mailbox: mailbox.value.trim(), file: st.file, token: inv.token });
      } catch (e) {
        msg.replaceChildren(errorBox(e));
      }
    }

    show(h("p", {}, h("a", { href: "#", onclick: (e) => { e.preventDefault(); home(); } }, "← Back")),
      fileSec, mapSec, keySec, sendSec, finalSec);
  }

  function describeTerms(t, role) {
    const other = role === "inviter" ? "acceptor" : "inviter";
    const list = (v) => v.length ? v.join(", ") : "nothing";
    return h("dl", { class: "terms" },
      h("dt", {}, "Purpose"), h("dd", {}, t.purpose || "(none given)"),
      h("dt", {}, "Result"), h("dd", {}, t.mode === "count" ? "only how many people you share" : "which people you share"),
      h("dt", {}, "Matched on"), h("dd", {}, t.keys.map(keyLabel).join(" → ")),
      h("dt", {}, "You send"), h("dd", {}, list(t.send[role])),
      h("dt", {}, "You receive"), h("dd", {}, list(t.send[other])));
  }

  function acceptScreen() {
    const token = h("textarea", { spellcheck: "false", autocomplete: "off", autocorrect: "off", autocapitalize: "off",
      "data-gramm": "false", placeholder: "ovl1.…" });
    const msg = h("div");
    const rest = h("div");
    const read = h("button", { class: "primary", onclick: () => {
      msg.replaceChildren();
      try {
        const inv = JSON.parse(W.read_invitation(token.value, nowSecs()));
        token.value = "";
        token.disabled = true;
        read.disabled = true;
        review(inv);
      } catch (e) {
        msg.replaceChildren(errorBox(e));
      }
    } }, "Read invitation");

    function review(inv) {
      const t = inv.terms;
      const st = { file: null, map: {}, send: {} };
      const fields = [...new Set(t.keys.flat())];
      const mapSec = h("section", { hidden: true });
      const consent = h("input", { type: "checkbox" });
      const err = h("div");
      const go = h("button", { class: "primary", onclick: () => {
        err.replaceChildren();
        try {
          if (!st.file) throw new Error("Choose your file.");
          for (const f of fields) if (!st.map[f]) throw new Error(`Choose the column for ${LABELS[f]}.`);
          for (const l of t.send.acceptor) if (!st.send[l]) throw new Error(`Choose the column to send as "${l}".`);
          if (!consent.checked) throw new Error("Tick the box to agree to these terms.");
          const columns = { fields: Object.fromEntries(fields.map((f) => [f, st.map[f]])), send: st.send };
          runScreen({ role: "acceptor", terms: t, columns, secret: inv.secret, mailbox: inv.mailbox, file: st.file });
        } catch (e) {
          err.replaceChildren(errorBox(e));
        }
      } }, "Agree and run the exchange");

      const renderMap = () => {
        mapSec.hidden = false;
        const sends = h("div", { class: "grid" });
        for (const l of t.send.acceptor) {
          const sel = h("select", { onchange: () => { st.send[l] = sel.value || undefined; } },
            h("option", { value: "" }, "(choose)"), st.file.header.map((c) => h("option", { value: c, selected: c === l }, c)));
          if (st.file.header.includes(l)) st.send[l] = l;
          sends.append(h("label", {}, `send as "${l}"`, sel));
        }
        mapSec.replaceChildren(h("h2", {}, "3. Which of your columns hold these?"),
          fieldMapping(st.file, fields, (m) => { st.map = m; }),
          t.send.acceptor.length ? h("div", {}, h("p", { class: "muted" }, "Columns your partner asked for:"), sends) : null,
          h("label", {}, consent, " I agree to these terms on behalf of my organization."), err, go);
      };

      if (!mailboxOk(inv.mailbox)) {
        rest.replaceChildren(errorBox("This invitation names a meeting place a browser cannot use (" + inv.mailbox +
          "). Use the overlap command-line tool to accept it."));
        return;
      }
      rest.replaceChildren(
        h("section", {}, h("h2", {}, "2. What your partner proposes"), describeTerms(t, "acceptor"),
          h("p", { class: "muted" }, "Mailbox server: " + inv.mailbox)),
        h("section", {}, h("h2", {}, "Your file"), pickFile((f) => { st.file = f; renderMap(); })),
        mapSec);
    }

    show(h("p", {}, h("a", { href: "#", onclick: (e) => { e.preventDefault(); home(); } }, "← Back")),
      h("section", {}, h("h2", {}, "1. The invitation"), token, h("div", { class: "row" }, read), msg), rest);
  }

  function download(name, text, type) {
    const url = URL.createObjectURL(new Blob([text], { type }));
    const a = h("a", { href: url, download: name });
    document.body.append(a);
    a.click();
    a.remove();
    setTimeout(() => URL.revokeObjectURL(url), 10_000);
  }

  async function runScreen(o) {
    const abort = { stopped: false };
    const log = h("ol", { class: "log" });
    const out = h("div");
    const stop = h("button", { onclick: () => { abort.stopped = true; stop.disabled = true; } }, "Stop");
    const tokenSec = o.token
      ? h("section", {}, h("h2", {}, "Send this invitation to your partner"),
        h("p", { class: "muted" }, "Use a channel you trust: whoever holds it can take your partner's place until it is used. Keep this page open; the exchange starts when they accept."),
        h("textarea", { readonly: true, spellcheck: "false" }, o.token),
        h("div", { class: "row" }, h("button", { onclick: async (e) => {
          try { await navigator.clipboard.writeText(o.token); e.target.textContent = "Copied"; }
          catch { e.target.textContent = "Select the text and copy it"; }
        } }, "Copy")))
      : null;
    show(tokenSec, h("section", {}, h("h2", {}, "Exchange"), describeTerms(o.terms, o.role), log, h("div", { class: "row" }, stop), out));
    const params = { role: o.role, terms: o.terms, columns: o.columns, secret: o.secret, timeoutMs: 24 * 3600 * 1000, maxYear: new Date().getFullYear() };
    const host = makeHost(o.mailbox, (s) => log.append(h("li", {}, s)), abort);
    try {
      const r = JSON.parse(await W.run_exchange(JSON.stringify(params), o.file.text, host));
      stop.remove();
      const stamp = new Date().toISOString().replace(/[:.]/g, "-");
      out.append(h("div", { class: "good" }, r.count != null ? `You share ${r.count.toLocaleString()} people.` : `${r.matches.toLocaleString()} people matched.`),
        r.ambiguous ? h("p", { class: "muted" }, `${r.ambiguous} rows stayed unmatched because a value matched more than one person.`) : null,
        h("div", { class: "row" },
          r.count == null ? h("button", { class: "primary", onclick: () => download(`overlap-matches-${stamp}.csv`, r.resultCsv, "text/csv") }, "Download matches (CSV)") : null,
          h("button", { onclick: () => download(`overlap-record-${stamp}.json`, r.recordJson, "application/json") }, "Download exchange record")),
        h("p", { class: "muted" }, "Nothing is saved in this browser. Download what you need before closing the page."),
        h("button", { onclick: home }, "Start again"));
    } catch (e) {
      stop.remove();
      out.append(errorBox(e), h("button", { onclick: home }, "Start again"));
    }
  }

  home();
})();
