// B01: description of a corpus file, without player names.
// Usage: node tools/bench/corpus.mjs GPV FILE.pgn[.zst]  -> one JSON line
import { createHash } from 'node:crypto'
import { spawn } from 'node:child_process'
import { readFileSync } from 'node:fs'
import { createInterface } from 'node:readline'
import { zstdDecompressSync } from 'node:zlib'

const [binary, file] = process.argv.slice(2)
const raw = readFileSync(file)
const bytes = file.endsWith('.zst') ? zstdDecompressSync(raw, { maxOutputLength: 2 ** 32 }) : raw
const tag = (text, name) => (text.match(new RegExp(`^\\[${name} "([^"]*)"\\]`, 'm')) ?? [])[1]
const bump = (m, k) => { m[k] = (m[k] ?? 0) + 1 }
// Lichess speed: estimated duration = base + 40 * increment (seconds).
const speed = tc => {
  if (!tc || tc === '-') return 'none'
  const [b, i] = tc.split('+').map(Number)
  const d = b + 40 * (i || 0)
  return d < 30 ? 'ultrabullet' : d < 180 ? 'bullet' : d < 480 ? 'blitz' : d < 1500 ? 'rapid' : 'classical'
}
const r = {
  file: file.split('/').pop(), sha256: createHash('sha256').update(raw).digest('hex'),
  bytes: raw.length, decoded_bytes: bytes.length, records: 0, published: 0, rejected: 0,
  partial: 0, plies: { min: null, p50: null, p90: null, p99: null, max: null, mean: null },
  months: {}, speeds: {}, results: {}, setup_fen: 0, variants: {},
  identical_records: 0, identical_moves: 0,
}
const plies = []
const seenRec = new Set()
const seenMoves = new Set()
const child = spawn(binary, ['positions', file, '--keep-prefix'], { stdio: ['ignore', 'pipe', 'inherit'] })
for await (const line of createInterface({ input: child.stdout, crlfDelay: Infinity })) {
  const v = JSON.parse(line)
  r.records++
  if (v.rejected) { r.rejected++; continue }
  r.published++
  if (v.partial) r.partial++
  const text = bytes.subarray(v.offset, v.offset + v.length).toString('utf8')
  plies.push(v.positions.length - 1)
  bump(r.months, (tag(text, 'UTCDate') ?? tag(text, 'Date') ?? '????.??').slice(0, 7))
  bump(r.speeds, speed(tag(text, 'TimeControl')))
  bump(r.results, tag(text, 'Result') ?? '?')
  if (tag(text, 'FEN')) r.setup_fen++
  bump(r.variants, tag(text, 'Variant') ?? 'Standard')
  const h = createHash('sha1').update(text).digest('base64')
  if (seenRec.has(h)) r.identical_records++; else seenRec.add(h)
  const m = createHash('sha1').update(v.positions.join('|')).digest('base64')
  if (seenMoves.has(m)) r.identical_moves++; else seenMoves.add(m)
}
plies.sort((a, b) => a - b)
const at = f => plies[Math.min(plies.length - 1, Math.floor(f * plies.length))]
r.plies = { min: plies[0], p50: at(0.5), p90: at(0.9), p99: at(0.99), max: plies.at(-1),
  mean: +(plies.reduce((a, b) => a + b, 0) / plies.length).toFixed(1) }
r.distinct_move_sequences = seenMoves.size
console.log(JSON.stringify(r))
