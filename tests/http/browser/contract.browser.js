// Contract of the TypeScript/JavaScript client in a real browser (SDK04,
// porte G3): the compiled ESM (dist/index.js) runs in headless Chromium,
// from a page on its own origin, against a gpv-server that allows that
// origin (CORS, preflight with Authorization). Same cases as the Node
// test, plus what only a browser checks: CORS refusal of an origin the
// server does not allow. Results are posted back to the page's origin.
import { connect, GpvError } from "./gpv.js";

const results = [];
const check = (name, cond, detail = "") => results.push({ name, ok: Boolean(cond), detail: String(detail) });
async function code(p) {
  try {
    await p;
    return "no error";
  } catch (e) {
    return e instanceof GpvError ? e.code : `not a GpvError: ${e}`;
  }
}

async function run() {
  const cfg = await (await fetch("config.json")).json();
  const T = cfg.tokens;
  const PGN = await (await fetch("contract.pgn")).text();
  // Import, pages, 64-bit integers, game bytes.
  const admin = await connect(cfg.url, { token: T.admin });
  const r = await admin.importPgn(PGN, { origin: "contract.pgn" });
  check("import generation is bigint", typeof r.generation === "bigint");
  const db = await connect(cfg.url, { token: T.read });
  const rows = [];
  for await (const row of db.rows("games limit 1")) rows.push(row);
  check("paged iteration", rows.length === 4, rows.length);
  check("ids are bigint", rows.every((x) => typeof x.game === "bigint" && typeof x.version === "bigint"));
  check("count", (await db.query("count games")).count === 4n);
  const big = 18446744073709551615n;
  const empty = await db.query('games where white = "Nobody, Z."', { seed: big });
  check("2^64-1 round trip", empty.certificate.sample.seed === big);
  check("certified empty", empty.certificate.empty === true);
  const one = await db.query('games where black = "Beta, B"');
  const pgn = new TextDecoder().decode(await db.game(one.rows[0].version));
  check("game bytes", /Qxf7#/.test(pgn));
  // Export (review 2026-12-10, API-6): Parquet and Arrow bytes.
  const pq = await db.export("games", { table: "moves" });
  const magic = (b, i) => new TextDecoder().decode(b.slice(i, i + 4));
  check("export parquet", magic(pq, 0) === "PAR1" && magic(pq, pq.length - 4) === "PAR1", pq.length);
  const ar = await db.export('games where black = "Beta, B"', { format: "arrow" });
  check("export arrow", ar[0] === 0xff && ar[1] === 0xff && ar[2] === 0xff && ar[3] === 0xff, ar.length);
  // Typed errors.
  check("syntax", (await code(db.query("games where ("))) === "syntax");
  check("cursor", (await code(db.query("games", { after: "nonsense" }))) === "cursor");
  check("not_found", (await code(db.game(999999n))) === "not_found");
  check("forbidden scope", (await code(db.importPgn(PGN))) === "forbidden");
  const bad = await connect(cfg.url, { token: "x".repeat(40) });
  check("unauthorized", (await code(bad.stat())) === "unauthorized");
  const ac = new AbortController();
  ac.abort();
  check("aborted", (await code(db.query("games", { signal: ac.signal }))) === "aborted");
  check("token not in String()", !String(db).includes(T.read));
  // Curation with an expected generation.
  const g = await admin.generation();
  const p = await admin.curate({ CreatePlayer: { player: 0 } }, { author: "op-1", expected: g });
  check("curation", typeof p.player === "bigint");
  check("stale", (await code(admin.curate({ CreateEvent: { event: 0 } }, { author: "op-1", expected: g }))) === "stale");
  // A server that does not allow this origin: the browser blocks the
  // answer (no Access-Control-Allow-Origin), the client reports transport.
  check("origin refused by CORS", (await code(connect(cfg.refused_url, { token: T.read }))) === "transport");
}

run()
  .catch((e) => check("run", false, e && e.stack ? e.stack : e))
  .finally(() =>
    fetch("/result", {
      method: "POST",
      body: JSON.stringify({ userAgent: navigator.userAgent, results }, (_, v) =>
        typeof v === "bigint" ? v.toString() : v),
    }),
  );
