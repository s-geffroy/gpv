// Independent oracle for VQL S3.4 (no code shared with gpv): PGN records
// split here, moves replayed by chess.js 1.4.0, structures transcribed by
// hand from docs/VQL.md §3.8, opening names read from the same pinned
// lichess-org/chess-openings files (data, CC0) and replayed by chess.js.
// Positions are compared on the first four FEN fields (CH02).
// Counts games where, at some position of the main line:
//   structure Carlsbad / isolated queen pawn, for white and for black;
//   material exactly K R P vs K R (white) ;
// and the classification (last named position) of each game.
// Usage: node tools/oracle/vql_names.mjs OPENINGS_DIR FILE.pgn...
import { readFileSync } from 'node:fs'
import { Chess } from 'chess.js'

const [dir, ...files] = process.argv.slice(2)
const key = (fen) => fen.split(' ').slice(0, 4).join(' ')
const named = new Map()
for (const f of ['a', 'b', 'c', 'd', 'e']) {
  for (const line of readFileSync(`${dir}/${f}.tsv`, 'utf8').split('\n').slice(1)) {
    const [eco, name, pgn] = line.split('\t')
    if (!pgn) continue
    const c = new Chess()
    for (const t of pgn.split(/\s+/)) if (!/^\d+\.$/.test(t)) c.move(t)
    const k = key(c.fen())
    if (!named.has(k)) named.set(k, { eco, name })
  }
}
// Pawn files and ranks of a colour, from chess.js's board.
function pawns(c, color) {
  const out = new Set()
  for (const row of c.board()) for (const sq of row) if (sq && sq.type === 'p' && sq.color === color) out.add(sq.square)
  return out
}
const onFile = (set, f) => [...set].some((s) => s[0] === f)
// Structures as white has them; `flip` reads the board for black.
const mirror = (s) => s[0] + String(9 - Number(s[1]))
function view(w, b, flip) {
  if (!flip) return { W: w, B: b }
  return { W: new Set([...b].map(mirror)), B: new Set([...w].map(mirror)) }
}
const STRUCT = {
  carlsbad: ({ W, B }) => W.has('d4') && W.has('e3') && !onFile(W, 'c') && B.has('c6') && B.has('d5') && !onFile(B, 'e'),
  iqp: ({ W }) => W.has('d4') && !onFile(W, 'c') && !onFile(W, 'e'),
}
function material(c) {
  const m = {}
  for (const row of c.board()) for (const sq of row) if (sq) { const k = sq.color === 'w' ? sq.type.toUpperCase() : sq.type; m[k] = (m[k] ?? 0) + 1 }
  return Object.keys(m).sort().map((k) => k + m[k]).join('')
}
const KRPkr = 'K1P1R1k1r1'
const res = { records: 0, refused: 0, carlsbad_w: 0, carlsbad_b: 0, iqp_w: 0, iqp_b: 0, krp_kr: 0, najdorf_reached: 0, class_najdorf: 0, class_b90_b99: 0, unclassified: 0 }
for (const file of files) {
  const text = readFileSync(file).toString('latin1')
  for (const rec of text.split(/\r?\n(?=\[Event )/)) {
    if (!rec.trim()) continue
    res.records++
    const fen = rec.match(/^\[FEN "([^"]*)"\]/m)
    let body = rec.replace(/^\[.*\]\s*$/gm, '').replace(/\{[^}]*\}/g, ' ').replace(/;[^\n]*/g, ' ')
    while (/\([^()]*\)/.test(body)) body = body.replace(/\([^()]*\)/g, ' ')
    const toks = body.split(/\s+/).map((t) => t.replace(/^\d+\.+/, '')).filter((t) => t && !/^\$\d+$/.test(t) && !/^(1-0|0-1|1\/2-1\/2|\*)$/.test(t))
    const c = fen ? new Chess(fen[1]) : new Chess()
    const f = { carlsbad_w: false, carlsbad_b: false, iqp_w: false, iqp_b: false, krp_kr: false, najdorf_reached: false }
    let last = null
    const look = () => {
      const w = pawns(c, 'w'), b = pawns(c, 'b')
      for (const [name, test] of Object.entries(STRUCT)) {
        if (test(view(w, b, false))) f[`${name}_w`] = true
        if (test(view(w, b, true))) f[`${name}_b`] = true
      }
      if (material(c) === KRPkr) f.krp_kr = true
      const n = named.get(key(c.fen()))
      if (n) { last = n; if (n.name.toLowerCase().includes('najdorf')) f.najdorf_reached = true }
    }
    look()
    try { for (const t of toks) { c.move(t, { strict: false }); look() } } catch { res.refused++ }
    for (const k of Object.keys(f)) if (f[k]) res[k]++
    if (!last) res.unclassified++
    else {
      if (last.name.toLowerCase().includes('najdorf')) res.class_najdorf++
      if (last.eco >= 'B90' && last.eco <= 'B99') res.class_b90_b99++
    }
  }
}
console.log(JSON.stringify({ oracle: 'chess.js 1.4.0', named_positions: named.size, ...res }))
