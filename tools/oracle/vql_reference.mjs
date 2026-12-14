// Independent oracle for the VQL reference query (topo §3.1), with no code
// shared with gpv: PGN records are split here, tags read here, moves
// replayed by chess.js 1.4.0.
//   white ~ "carlsen" and date certain in 2015..2020
//   and reaches pattern { white N on d5; black P on {d6, e6} }
//   and line "e4 c5 Nf3 d6"
// Prints one JSON line per matching game (White, Black, Date, Event), then
// a summary. Files are read as Latin-1 (the PGN standard's encoding).
// Usage: node tools/oracle/vql_reference.mjs FILE.pgn...
import { readFileSync } from 'node:fs'
import { Chess } from 'chess.js'

const fold = (s) => s.normalize('NFD').replace(/\p{M}/gu, '').toLowerCase()
const certain = (date) => {
  const m = /^(\d{4})\.(\d\d|\?\?)\.(\d\d|\?\?)$/.exec(date ?? '')
  if (!m) return false
  const y = Number(m[1])
  return y >= 2015 && y <= 2020
}
const LINE = ['e4', 'c5', 'Nf3', 'd6']
const pattern = (c) => {
  const n = c.get('d5'); const d6 = c.get('d6'); const e6 = c.get('e6')
  const pawn = (p) => p && p.type === 'p' && p.color === 'b'
  return n && n.type === 'n' && n.color === 'w' && (pawn(d6) || pawn(e6))
}
const summary = { files: 0, records: 0, prefiltered: 0, chessjs_refused: 0, matched: 0 }
for (const file of process.argv.slice(2)) {
  summary.files++
  const text = readFileSync(file).toString('latin1')
  // A record starts at a tag line following a blank line or the start.
  const records = text.split(/\r?\n(?=\[Event )/)
  for (const rec of records) {
    if (!rec.trim()) continue
    summary.records++
    const tags = {}
    for (const m of rec.matchAll(/^\[(\w+)\s+"((?:[^"\\]|\\.)*)"\]/gm)) tags[m[1]] = m[2].replace(/\\(.)/g, '$1')
    if (!fold(tags.White ?? '').includes('carlsen') || !certain(tags.Date)) continue
    if (tags.FEN || tags.SetUp === '1') continue
    summary.prefiltered++
    const c = new Chess()
    try { c.loadPgn(rec, { strict: false }) } catch { summary.chessjs_refused++; continue }
    const history = c.history()
    if (LINE.some((san, i) => history[i] !== san)) continue
    const replay = new Chess()
    let hit = pattern(replay)
    for (const san of history) { if (hit) break; replay.move(san); hit = pattern(replay) }
    if (!hit) continue
    summary.matched++
    console.log(JSON.stringify({ white: tags.White, black: tags.Black, date: tags.Date, event: tags.Event }))
  }
}
console.log(JSON.stringify({ summary }))
