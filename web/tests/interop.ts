// Browser build <-> CLI interoperability test.
//
// Loads the scripts from dist/overlap.html (the same WebAssembly and bindings a browser runs),
// creates an invitation as the inviter, has the native CLI accept and run as the acceptor, and
// checks both sides' results.
//
//   overlap mailbox-server --listen 127.0.0.1:8787 &
//   deno run --allow-read --allow-write --allow-run --allow-net=127.0.0.1 web/tests/interop.ts \
//     dist/overlap.html target/debug/overlap examples

const [htmlPath, cliPath, examples] = Deno.args;
const MAILBOX = "http://127.0.0.1:8787";

const html = await Deno.readTextFile(htmlPath);
const scripts = [...html.matchAll(/<script>([\s\S]*?)<\/script>/g)].map((m) => m[1]);
(0, eval)(scripts[0] + "\n;globalThis.wasm_bindgen = wasm_bindgen;");
(0, eval)(scripts[1]);
// deno-lint-ignore no-explicit-any
const g = globalThis as any;
const bytes = Uint8Array.from(atob(g.OVERLAP_WASM), (c: string) => c.charCodeAt(0));
await g.wasm_bindgen({ module_or_path: await WebAssembly.compile(bytes) });
const W = g.wasm_bindgen;

// The same mailbox client as web/app.js.
const url = (box: string, name = "") => `${MAILBOX}/v1/${box}/${name}`;
const host = {
  async put(box: string, name: string, data: Uint8Array) {
    const r = await fetch(url(box, name), { method: "PUT", body: data });
    await r.body?.cancel();
    if (r.status !== 204) throw new Error(`put ${r.status}`);
  },
  async get(box: string, name: string, waitMs: number) {
    const r = await fetch(`${url(box, name)}?wait=${Math.floor(waitMs / 1000)}`);
    if (r.status === 404) {
      await r.body?.cancel();
      return null;
    }
    return new Uint8Array(await r.arrayBuffer());
  },
  async del(box: string, name: string) {
    const r = await fetch(url(box, name), { method: "DELETE" });
    await r.body?.cancel();
  },
  async list(box: string, prefix: string) {
    return (await fetch(`${url(box)}?prefix=${encodeURIComponent(prefix)}`)).json();
  },
  sleep: (ms: number) => new Promise((r) => setTimeout(r, ms)),
  now: () => Date.now(),
  status: (s: string) => console.error(`browser side: ${s}`),
  aborted: () => false,
  run: (b: Uint8Array) => Promise.resolve(W.run_op(b)),
  threads: 1,
};

const terms = {
  v: 1, purpose: "interop test", mode: "match",
  keys: [["ssn"], ["last", "first", "dob"], ["first", "dob", "zip"]],
  send: { inviter: ["case_manager"], acceptor: ["enrolled"] },
  minBucket: 8, minIntervalHours: 0, allowWeakKeys: false,
};
const inv = JSON.parse(W.make_invitation(JSON.stringify(terms), MAILBOX, Math.floor(Date.now() / 1000), 1));
const dir = await Deno.makeTempDir();
await Deno.writeTextFile(`${dir}/invitation.txt`, inv.token);

const cli = async (args: string[]) => {
  const out = await new Deno.Command(cliPath, { args, cwd: dir }).output();
  const text = new TextDecoder().decode(out.stdout) + new TextDecoder().decode(out.stderr);
  if (!out.success) throw new Error(`overlap ${args[0]} failed:\n${text}`);
  return text;
};
await cli(["accept", "@invitation.txt", `${examples}/agency_b.csv`, "--yes"]);
const ex = JSON.parse(await Deno.readTextFile(`${dir}/exchange.json`));
ex.columns.send = { enrolled: "enrolled" };
ex.columns.id = "person";
await Deno.writeTextFile(`${dir}/exchange.json`, JSON.stringify(ex));

const acceptor = cli(["run", "exchange.json", `${examples}/agency_b.csv`, "out", "--quiet"]);
const params = {
  role: "inviter", terms,
  columns: { fields: { ssn: "ssn", first: "first", last: "last", dob: "dob", zip: "zip" }, send: { case_manager: "case_manager" }, id: "client_id" },
  secret: inv.secret, timeoutMs: 120_000, maxYear: new Date().getFullYear(),
};
const r = JSON.parse(await W.run_exchange(JSON.stringify(params), await Deno.readTextFile(`${examples}/agency_a.csv`), host));
console.log(await acceptor);

const cliCsv = await Deno.readTextFile(`${dir}/out/${[...Deno.readDirSync(`${dir}/out`)].find((e) => e.name.startsWith("matches"))!.name}`);
const expectBrowser = "client_id,matched_on,partner_enrolled\r\nc1,ssn,2024-01-02\r\nc2,last+first+dob,2024-02-03\r\nc3,first+dob+zip,2024-03-04\r\nc5,last+first+dob,2024-05-06\r\n";
const expectCli = "person,matched_on,partner_case_manager\r\np1,ssn,M. Ortiz\r\np2,last+first+dob,J. Chen\r\np3,first+dob+zip,J. Chen\r\np5,last+first+dob,\"'=HYPERLINK(\"\"http://example.invalid\"\")\"\r\n";
const ok = r.resultCsv === expectBrowser && cliCsv === expectCli;
console.log(ok ? "PASS: browser build and CLI agree" : `FAIL\nbrowser:\n${r.resultCsv}\ncli:\n${cliCsv}`);
await Deno.remove(dir, { recursive: true });
Deno.exit(ok ? 0 : 1);
