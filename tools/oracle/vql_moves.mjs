// Independent oracle for VQL S3.3 (no code shared with gpv): PGN records
// split here, moves replayed by chess.js 1.4.0, positions compared on the
// first four FEN fields (the exact key of CH02, as in realcorpus.mjs).
//   paths from START to B within 4   (B: after 1. d4 Nf6 2. c4 e6)
//   moves where position = B          (grouped by move: rows and games)
// Horizon: the first 60 plies of each game are replayed; the report says
// how many games were longer (an occurrence beyond would be missed).
// Usage: node tools/oracle/vql_moves.mjs FILE.pgn...
import { readFileSync } from 'node:fs'
import { Chess } from 'chess.js'

const HORIZON = 60
const WITHIN = 4
const key = (fen) => fen.split(' ').slice(0, 4).join(' ')
const START = key(new Chess().fen())
const b = new Chess(); for (const m of ['d4', 'Nf6', 'c4', 'e6']) b.move(m)
const B = key(b.fen())
const paths = new Map(); const moves = new Map()
const add = (map, k, game) => { const e = map.get(k) ?? { rows: 0, games: new Set() }; e.rows++; e.games.add(game); map.set(k, e) }
const summary = { files: 0, records: 0, skipped_fen: 0, refused: 0, beyond_horizon: 0 }
let game = 0
for (const file of process.argv.slice(2)) {
  summary.files++
  const text = readFileSync(file).toString('latin1')
  for (const rec of text.split(/\r?\n(?=\[Event )/)) {
    if (!rec.trim()) continue
    summary.records++; game++
    if (/^\[(FEN|SetUp) /m.test(rec)) { summary.skipped_fen++; continue }
    // Movetext tokens: drop comments, variations, NAGs, numbers, results.
    let body = rec.replace(/^\[.*\]\s*$/gm, '').replace(/\{[^}]*\}/g, ' ').replace(/;[^\n]*/g, ' ')
    while (/\([^()]*\)/.test(body)) body = body.replace(/\([^()]*\)/g, ' ')
    const toks = body.split(/\s+/).filter((t) => t && !/^\d+\.+$/.test(t) && !/^\$\d+$/.test(t) && !/^(1-0|0-1|1\/2-1\/2|\*)$/.test(t))
      .map((t) => t.replace(/^\d+\.+/, '')).filter(Boolean)
    if (toks.length > HORIZON) summary.beyond_horizon++
    const c = new Chess(); const keys = [key(c.fen())]; const sans = []
    try {
      for (const t of toks.slice(0, HORIZON)) { const m = c.move(t, { strict: false }); sans.push(m.san); keys.push(key(c.fen())) }
    } catch { summary.refused++ }
    for (let i = 0; i < keys.length; i++) {
      if (keys[i] === B && i < sans.length) add(moves, sans[i], game)
      if (keys[i] !== START) continue
      for (let j = i + 1; j <= Math.min(i + WITHIN, keys.length - 1); j++) {
        if (keys[j] === START) break
        if (keys[j] === B) { add(paths, sans.slice(i, j).join(' '), game); break }
      }
    }
  }
}
const out = (map) => [...map].map(([k, e]) => ({ k, rows: e.rows, games: e.games.size })).sort((a, b) => b.rows - a.rows || a.k.localeCompare(b.k))
console.log(JSON.stringify({ summary, paths: out(paths), moves: out(moves) }))
