// Contract of the TypeScript/JavaScript client (SDK04, SDK09) against a
// real server: run by tests/http/run.sh with GPV_URL_TS and the tokens.
import { test } from "node:test";
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { connect, GpvError } from "../dist/index.js";

const URL = process.env.GPV_URL_TS;
const T = { read: process.env.GPV_TOKEN_READ, import: process.env.GPV_TOKEN_IMPORT, admin: process.env.GPV_TOKEN_ADMIN };
const PGN = readFileSync(new globalThis.URL("../../../tests/fixtures/contract.pgn", import.meta.url), "utf8");

const rejects = (p, code) => assert.rejects(p, (e) => e instanceof GpvError && e.code === code);

test("import, pages, bigint, games", async () => {
  const admin = await connect(URL, { token: T.admin });
  const r = await admin.importPgn(PGN, { origin: "contract.pgn" });
  assert.equal(typeof r.generation, "bigint");
  const db = await connect(URL, { token: T.read });
  const rows = [];
  for await (const row of db.rows("games limit 1")) rows.push(row);
  assert.equal(rows.length, 4);
  assert.ok(rows.every((x) => typeof x.game === "bigint" && typeof x.version === "bigint"));
  const occ = await db.query('occurrences where move "e4" limit 3');
  assert.ok(occ.rows.every((x) => typeof x.ply === "number"));
  assert.equal((await db.query("count games")).count, 4n);
  const big = 18446744073709551615n;
  const empty = await db.query('games where white = "Nobody, Z."', { seed: big });
  assert.equal(empty.certificate.sample.seed, big);
  assert.equal(empty.certificate.empty, true);
  assert.equal(empty.certificate.certainty, "certain");
  const grouped = await db.query("count games by result");
  assert.ok(Array.isArray(grouped.groups) && grouped.groups.length > 0);
  assert.equal(typeof grouped.groups[0].count, "bigint");
  const one = await db.query('games where black = "Beta, B"');
  const pgn = new TextDecoder().decode(await db.game(one.rows[0].version));
  assert.match(pgn, /Qxf7#/);
});

test("errors", async () => {
  const db = await connect(URL, { token: T.read });
  await rejects(db.query("games where ("), "syntax");
  await rejects(db.query("games", { after: "nonsense" }), "cursor");
  await rejects(db.game(999999n), "not_found");
  await rejects(db.importPgn(PGN), "forbidden");
  // This server caps exports at 64 bytes (tests/http/run.sh): the cap's
  // error reaches the client as its code (review 2026-12-10, API-6).
  await rejects(db.export("games"), "too_large");
  await rejects((await connect(URL, { token: "x".repeat(40) })).stat(), "unauthorized");
  await rejects(connect("http://127.0.0.1:9", { token: "x" }), "transport");
  const ac = new AbortController();
  ac.abort();
  await rejects(db.query("games", { signal: ac.signal }), "aborted");
  assert.ok(!String(db).includes(T.read));
});

test("discovery", async () => {
  const db = await connect(URL, { token: T.read });
  const lang = await db.language();
  for (const x of lang.examples) await db.query(x.query);
  const c = await db.content();
  assert.equal(typeof c.games, "bigint");
  assert.equal(c.games, (await db.query("count games")).count);
});

test("curation", async () => {
  const admin = await connect(URL, { token: T.admin });
  const g = await admin.generation();
  const r = await admin.curate({ CreatePlayer: { player: 0 } }, { author: "op-1", expected: g });
  assert.equal(typeof r.player, "bigint");
  await rejects(admin.curate({ CreateEvent: { event: 0 } }, { author: "op-1", expected: g }), "stale");
});
