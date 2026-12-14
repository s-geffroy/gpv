// B03 query parameters, drawn from the tuning sample only (Lichess
// 2013-01), by the rules of docs/BANCS-PROTOCOLE.md §5. Deterministic.
// Usage: node tools/bench/derive.mjs GPV FILE.pgn.zst > params.json
import { spawn } from 'node:child_process'
import { readFileSync } from 'node:fs'
import { createInterface } from 'node:readline'
import { zstdDecompressSync } from 'node:zlib'

const [binary, file] = process.argv.slice(2)
const bytes = zstdDecompressSync(readFileSync(file), { maxOutputLength: 2 ** 32 })
const tag = (text, name) => (text.match(new RegExp(`^\\[${name} "([^"]*)"\\]`, 'm')) ?? [])[1]
const players = new Map()
const firstSeen = []
const atPly = new Map() // FEN at ply 12 -> [count, first record index]
const records = []
const child = spawn(binary, ['positions', file, '--keep-prefix'], { stdio: ['ignore', 'pipe', 'inherit'] })
let i = 0
for await (const line of createInterface({ input: child.stdout, crlfDelay: Infinity })) {
  const v = JSON.parse(line)
  if (v.rejected) continue
  const text = bytes.subarray(v.offset, v.offset + v.length).toString('utf8')
  for (const side of ['White', 'Black']) {
    const p = tag(text, side)
    if (!players.has(p)) firstSeen.push(p)
    players.set(p, (players.get(p) ?? 0) + 1)
  }
  const fen = v.positions[12]
  if (fen) {
    const e = atPly.get(fen) ?? [0, i]
    e[0]++
    atPly.set(fen, e)
  }
  records.push({ text, plies: v.positions.length - 1 })
  i++
}
const byCount = [...players.entries()].sort((a, b) => b[1] - a[1] || (a[0] < b[0] ? -1 : 1))
const rarePlayer = firstSeen.find(p => players.get(p) === 1)
// Rare position: first record (file order) whose ply-12 position is unique.
let rareIndex = -1
let rareFen = null
for (const [fen, [n, first]] of atPly) {
  if (n === 1 && (rareIndex < 0 || first < rareIndex)) { rareIndex = first; rareFen = fen }
}
// Its moves 7 to 12 (plies 7..12) as a sequence, from the movetext.
const movetext = records[rareIndex].text.split(/\n\s*\n/)[1] ?? ''
const sans = movetext.replace(/\{[^}]*\}/g, ' ').split(/\s+/)
  .filter(t => t && !/^\d+\.+$/.test(t) && !/^(1-0|0-1|1\/2-1\/2|\*)$/.test(t))
  .map(t => t.replace(/^\d+\.+/, ''))
console.log(JSON.stringify({
  sample: file.split('/').pop(),
  games: records.length,
  frequent_player: { name: byCount[0][0], games: byCount[0][1] },
  rare_player: { name: rarePlayer, games: 1 },
  rare_position: { fen: rareFen, record: rareIndex },
  rare_sequence: sans.slice(6, 12).join(' '),
}, null, 1))
