// Summarises `gpv positions` JSON lines: games, positions, rejections by cause.
// Usage: gpv positions F.pgn [flags] | node tools/corpus_report.mjs NAME
import { createInterface } from 'node:readline'
const name = process.argv[2] ?? 'stdin'
const r = { name, records: 0, published: 0, partial: 0, positions: 0, with_diagnostics: 0, rejected: 0, causes: {}, examples: {} }
for await (const line of createInterface({ input: process.stdin })) {
  const v = JSON.parse(line)
  r.records++
  if (v.rejected) {
    r.rejected++
    const cause = v.rejected.replace(/ply \d+: \S+: /, 'ply N: MOVE: ').replace(/\(\d+ candidates\)/, '(N)')
    r.causes[cause] = (r.causes[cause] ?? 0) + 1
    r.examples[cause] ??= { offset: v.offset, rejected: v.rejected }
  } else {
    r.published++
    r.positions += v.positions.length
    if (v.partial) r.partial++
    if (v.diagnostics) r.with_diagnostics++
  }
}
console.log(JSON.stringify(r))
