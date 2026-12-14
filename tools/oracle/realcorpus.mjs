// Independent check of a real corpus: for each record found by gpv, chess.js
// 1.4.0 replays the same bytes; positions (4 FEN fields) must be identical.
// A `.zst` file is decompressed here by Node's zlib (reference libzstd), an
// implementation independent of the one in gpv: offsets found by gpv in its
// own decoded stream must point to the same records.
// Usage: node tools/oracle/realcorpus.mjs GPV FILE.pgn[.zst]
import assert from 'node:assert/strict'
import { spawn } from 'node:child_process'
import { readFileSync } from 'node:fs'
import { createInterface } from 'node:readline'
import { zstdDecompressSync } from 'node:zlib'
import { Chess } from 'chess.js'

const [binary, file] = process.argv.slice(2)
let bytes = readFileSync(file)
if (file.endsWith('.zst')) bytes = zstdDecompressSync(bytes, { maxOutputLength: 2 ** 32 })
const report = { file, decoded_bytes: bytes.length, records: 0, compared: 0, positions: 0, chessjs_refused: 0, mismatches: 0, first_mismatch: null }
const child = spawn(binary, ['positions', file, '--keep-prefix'], { stdio: ['ignore', 'pipe', 'inherit'] })
let covered = 0
for await (const line of createInterface({ input: child.stdout, crlfDelay: Infinity })) {
  const v = JSON.parse(line)
  report.records++
  covered += v.length
  if (v.rejected || v.partial) continue
  const text = bytes.subarray(v.offset, v.offset + v.length).toString('latin1')
  const chess = new Chess()
  try { chess.loadPgn(text, { strict: false }) } catch { report.chessjs_refused++; continue }
  const history = chess.history({ verbose: true })
  const replay = new Chess(history[0]?.before ?? chess.fen())
  const fens = [replay.fen().split(' ').slice(0, 4).join(' ')]
  for (const m of history) { replay.move(m.san); fens.push(replay.fen().split(' ').slice(0, 4).join(' ')) }
  report.compared++
  report.positions += fens.length
  try { assert.deepEqual(v.positions, fens) } catch {
    report.mismatches++
    report.first_mismatch ??= { offset: v.offset, gpv: v.positions.length, chessjs: fens.length }
  }
}
const code = await new Promise((resolve) => child.on('close', resolve))
report.gpv_exit = code
// Records cover the decoded text, except leading blank lines and a BOM.
report.bytes_covered = covered
report.status = code === 0 && report.mismatches === 0 && report.chessjs_refused === 0 && covered <= bytes.length && covered > 0 ? 'PASS' : 'FAIL'
console.log(JSON.stringify(report))
