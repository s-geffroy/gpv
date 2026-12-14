// Independent oracle for the unfiltered explorer (EXP01, S3.5); no code
// shared with gpv. PGN records split here, main lines replayed by
// chess.js 1.4.0 (variations dropped), positions compared on the first
// four FEN fields (the exact key of CH02, as in realcorpus.mjs).
// Rules (docs/EXPLORER.md): the unit is the game; a game counts once per
// (P, move) and once in the games through P; games set up at P (FEN) are
// excluded and counted apart; results 1-0 / 0-1 / 1/2-1/2, anything else
// unknown; a rating is the digits of WhiteElo / BlackElo (trailing ? or P
// allowed; "", ?, -, 0 unknown); a date YYYY.MM.DD with ?? parts covers
// its whole period; means and percentages rounded half up; performance =
// mean opponent rating + FIDE dp (table 8.1.2) of the score rounded to the
// hundredth. A game whose main line chess.js refuses is skipped (count
// reported).
// Usage: node tools/oracle/explorer.mjs FEN FILE.pgn...
import { readFileSync } from 'node:fs'
import { Chess } from 'chess.js'

const key = (fen) => fen.split(' ').slice(0, 4).join(' ')
const [target, ...files] = process.argv.slice(2)
const P = key(new Chess(target).fen())
const stm = target.split(' ')[1]
const START = key(new Chess().fen())

const DP = [0, 7, 14, 21, 29, 36, 43, 50, 57, 65, 72, 80, 87, 95, 102, 110, 117, 125, 133, 141, 149, 158,
  166, 175, 184, 193, 202, 211, 220, 230, 240, 251, 262, 273, 284, 296, 309, 322, 336, 351, 366,
  383, 401, 422, 444, 470, 501, 538, 589, 677, 800]
const dp = (p2, n) => {
  const h = Math.min(100, Math.floor((p2 * 100 + n) / (2 * n)))
  return h >= 50 ? DP[h - 50] : -DP[50 - h]
}
const tag = (rec, name) => { const m = rec.match(new RegExp(`^\\[${name} "([^"]*)"\\]`, 'm')); return m ? m[1].trim() : undefined }
const rating = (raw) => {
  if (raw === undefined || ['', '?', '-', '0'].includes(raw)) return null
  const d = raw.replace(/[?Pp]$/, '')
  if (!/^\d+$/.test(d)) return null
  const v = Number(d); return v <= 65535 ? v : null
}
const daysIn = (y, m) => new Date(Date.UTC(y, m, 0)).getUTCDate()
const period = (raw) => {
  const p = (raw ?? '').trim().split('.')
  if (p.length !== 3) return null
  const f = (s, w) => (s.length === w && /^\?+$/.test(s)) ? null : (s.length === w && /^\d+$/.test(s) ? Number(s) : NaN)
  const [y, m, d] = [f(p[0], 4), f(p[1], 2), f(p[2], 2)]
  if ([y, m, d].some(Number.isNaN) || y === null || y === 0) return null
  if (m === null) return [[y, 1, 1], [y, 12, 31]]
  if (m < 1 || m > 12) return null
  if (d === null) return [[y, m, 1], [y, m, daysIn(y, m)]]
  if (d < 1 || d > daysIn(y, m)) return null
  return [[y, m, d], [y, m, d]]
}
const cmp = (a, b) => a[0] - b[0] || a[1] - b[1] || a[2] - b[2]
const result = (r) => ({ '1-0': 0, '1/2-1/2': 1, '0-1': 2 })[r] ?? 3

const moves = new Map()
const out = { games: 0, ended: 0, setup: 0, refused: 0, records: 0 }
let id = 0
for (const file of files) {
  const text = readFileSync(file).toString('latin1')
  for (const rec of text.split(/\r?\n(?=\[Event )/)) {
    if (!rec.trim()) continue
    out.records++; id++
    let body = rec.replace(/^\[.*\]\s*$/gm, '').replace(/\{[^}]*\}/g, ' ').replace(/;[^\n]*/g, ' ')
    while (/\([^()]*\)/.test(body)) body = body.replace(/\([^()]*\)/g, ' ')
    const toks = body.split(/\s+/).filter((t) => t && !/^\d+\.+$/.test(t) && !/^\$\d+$/.test(t) && !/^(1-0|0-1|1\/2-1\/2|\*)$/.test(t))
      .map((t) => t.replace(/^\d+\.+/, '')).filter(Boolean)
    const fen = tag(rec, 'FEN')
    let c
    try { c = fen ? new Chess(fen) : new Chess() } catch { out.refused++; continue }
    const keys = [key(c.fen())]; const sans = []
    try {
      for (const t of toks) { const m = c.move(t, { strict: false }); sans.push(m.san); keys.push(key(c.fen())) }
    } catch { out.refused++; continue }
    if (!keys.includes(P)) continue
    if (keys[0] === P && keys[0] !== START && fen) { out.setup++; continue }
    out.games++
    const played = new Set()
    keys.forEach((k, i) => { if (k === P) { if (i < sans.length) played.add(sans[i]); else out.ended++ } })
    const r = result(tag(rec, 'Result'))
    const w = rating(tag(rec, 'WhiteElo')); const b = rating(tag(rec, 'BlackElo'))
    const per = period(tag(rec, 'Date')); const raw = tag(rec, 'Date') ?? '????.??.??'
    const p2 = r === 3 ? null : (r === 1 ? 1 : ((r === 0) === (stm === 'w') ? 2 : 0))
    const opp = stm === 'w' ? b : w
    for (const san of played) {
      const e = moves.get(san) ?? { san, games: 0, res: [0, 0, 0, 0], we: [0, 0], be: [0, 0], first: null, last: null, unknown_dates: 0, p2: 0, scored: 0, po: 0, pp2: 0, pn: 0 }
      e.games++; e.res[r]++
      if (w !== null) { e.we[0] += w; e.we[1]++ }
      if (b !== null) { e.be[0] += b; e.be[1]++ }
      if (per) {
        if (!e.first || cmp(per[0], e.first[0]) < 0) e.first = [per[0], raw]
        if (!e.last || cmp(per[1], e.last[0]) > 0) e.last = [per[1], raw]
      } else e.unknown_dates++
      if (p2 !== null) { e.p2 += p2; e.scored++; if (opp !== null) { e.po += opp; e.pp2 += p2; e.pn++ } }
      moves.set(san, e)
    }
  }
}
const mean = ([s, n]) => n ? { mean: Math.floor((2 * s + n) / (2 * n)), count: n } : null
out.moves = [...moves.values()].sort((a, b) => b.games - a.games || (a.san < b.san ? -1 : a.san > b.san ? 1 : 0)).map((e) => ({
  san: e.san, games: e.games, white_wins: e.res[0], draws: e.res[1], black_wins: e.res[2], unknown: e.res[3],
  white_elo: mean(e.we), black_elo: mean(e.be), first_date: e.first?.[1] ?? null, last_date: e.last?.[1] ?? null,
  unknown_dates: e.unknown_dates,
  score: e.scored ? Math.floor((e.p2 * 500 + Math.floor(e.scored / 2)) / e.scored) / 10 : null,
  performance: e.pn ? Math.floor((2 * e.po + e.pn) / (2 * e.pn)) + dp(e.pp2, e.pn) : null,
  performance_games: e.pn,
}))
console.log(JSON.stringify(out))
