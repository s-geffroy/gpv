// B05 witness: the corpus in SQLite (node:sqlite), a general-purpose DBMS
// with a plain schema (docs/BANCS-PROTOCOLE.md §8). Positions come from
// `gpv positions` (the witness measures storage and query costs, not PGN
// parsing); headers and SAN moves are read from the records themselves.
//   node tools/bench/sqlite_witness.mjs build DB GPV FILE...
//   node tools/bench/sqlite_witness.mjs query DB QUERIES.json WARM
import { createHash } from 'node:crypto'
import { spawn } from 'node:child_process'
import { readFileSync, statSync } from 'node:fs'
import { createInterface } from 'node:readline'
import { DatabaseSync } from 'node:sqlite'
import { zstdDecompressSync } from 'node:zlib'

const [what, dbPath, ...rest] = process.argv.slice(2)
const tag = (text, name) => (text.match(new RegExp(`^\\[${name} "([^"]*)"\\]`, 'm')) ?? [])[1] ?? null
const elo = s => (s && /^\d+$/.test(s) ? Number(s) : null)
// Position key: first 8 bytes of SHA-1 of the 4-field FEN, as a signed int64.
const key = fen => createHash('sha1').update(fen.split(' ').slice(0, 4).join(' ')).digest().readBigInt64BE(0)
const sans = text => (text.split(/\n\s*\n/)[1] ?? '')
  .replace(/\{[^}]*\}/g, ' ').replace(/\([^)]*\)/g, ' ').replace(/\$\d+/g, ' ')
  .split(/\s+/).map(t => t.replace(/^\d+\.+/, '').replace(/[+#!?]+$/, ''))
  .filter(t => t && !/^(1-0|0-1|1\/2-1\/2|\*)$/.test(t))
const out = row => console.log(JSON.stringify({ witness: 'sqlite', sqlite: db.prepare('select sqlite_version() v').get().v, utc: new Date().toISOString(), ...row }))

const db = new DatabaseSync(dbPath)
if (what === 'build') {
  const [binary, ...files] = rest
  db.exec(`pragma journal_mode = off; pragma synchronous = off;
    create table games (id integer primary key, white text, black text, event text, date text,
      result text, white_elo integer, black_elo integer, eco text, plies integer, moves text);
    create table positions (key integer not null, game integer not null, ply integer not null);`)
  const ig = db.prepare('insert into games values (?,?,?,?,?,?,?,?,?,?,?)')
  const ip = db.prepare('insert into positions values (?,?,?)')
  let id = 0
  const t0 = performance.now()
  let parse = 0
  for (const file of files) {
    const raw = readFileSync(file)
    const bytes = file.endsWith('.zst') ? zstdDecompressSync(raw, { maxOutputLength: 2 ** 32 }) : raw
    const child = spawn(binary, ['positions', file, '--keep-prefix'], { stdio: ['ignore', 'pipe', 'inherit'] })
    db.exec('begin')
    for await (const line of createInterface({ input: child.stdout, crlfDelay: Infinity })) {
      const p0 = performance.now()
      const v = JSON.parse(line)
      if (v.rejected) continue
      const text = bytes.subarray(v.offset, v.offset + v.length).toString('utf8')
      const moves = sans(text)
      parse += performance.now() - p0
      ig.run(id, tag(text, 'White'), tag(text, 'Black'), tag(text, 'Event'), tag(text, 'UTCDate') ?? tag(text, 'Date'),
        tag(text, 'Result'), elo(tag(text, 'WhiteElo')), elo(tag(text, 'BlackElo')), tag(text, 'ECO'),
        v.positions.length - 1, ` ${moves.join(' ')} `)
      v.positions.forEach((fen, ply) => ip.run(key(fen), id, ply))
      id++
    }
    db.exec('commit')
  }
  const loaded = performance.now()
  db.exec(`create index positions_key on positions (key, game);
    create index games_white on games (white); create index games_black on games (black);
    create index games_date on games (date); create index games_eco on games (eco);
    create index games_elo on games (white_elo, black_elo);`)
  const indexed = performance.now()
  db.exec('vacuum')
  out({ kind: 'build', games: id, load_s: (loaded - t0) / 1000, of_which_parse_s: parse / 1000,
    index_s: (indexed - loaded) / 1000, total_s: (performance.now() - t0) / 1000, bytes: statSync(dbPath).size })
} else if (what === 'query') {
  const [qfile, warmS] = rest
  const warm = Number(warmS)
  for (const q of JSON.parse(readFileSync(qfile, 'utf8'))) {
    const st = db.prepare(q.sql)
    st.all(...(q.args ?? []).map(a => (a?.fen ? key(a.fen) : a)))
    for (let i = 0; i < warm; i++) {
      const t0 = performance.now()
      const rows = st.all(...(q.args ?? []).map(a => (a?.fen ? key(a.fen) : a)))
      out({ kind: 'query', id: q.id, cls: q.cls, cache: 'warm', rep: i, wall_s: (performance.now() - t0) / 1000,
        rows: rows.length, count: rows[0]?.n ?? null })
    }
  }
}
