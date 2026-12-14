// Compares, record by record, two `gpv positions` outputs: the PGN rendered
// by GP-V's SCID reader and a reference PGN (Scid's own export, or the PGN
// the base was built from). Positions and SAN must be identical.
// Usage: node tools/oracle/scid_compare.mjs OURS.jsonl REFERENCE.jsonl
import { readFileSync } from 'node:fs'
// Lines are parsed one at a time: outputs of large bases exceed the
// maximum string length of V8.
function* lines(file) {
  const buf = readFileSync(file)
  let start = 0
  while (start < buf.length) {
    let end = buf.indexOf(10, start)
    if (end < 0) end = buf.length
    if (end > start) yield JSON.parse(buf.toString('utf8', start, end))
    start = end + 1
  }
}
const [fileOurs, fileRef] = process.argv.slice(2)
const itA = lines(fileOurs), itB = lines(fileRef)
const report = { ours: 0, reference: 0, compared: 0, positions: 0, mismatches: 0, rejected_ours: 0, rejected_reference: 0, first_mismatch: null }
for (let i = 0; ; i++) {
  const na = itA.next(), nb = itB.next()
  if (!na.done) report.ours++
  if (!nb.done) report.reference++
  if (na.done || nb.done) {
    for (const _ of na.done ? itB : itA) na.done ? report.reference++ : report.ours++
    break
  }
  const a = na.value, b = nb.value
  if (a.rejected) report.rejected_ours++
  if (b.rejected) report.rejected_reference++
  if (a.rejected || b.rejected) {
    if (!(a.rejected && b.rejected)) { report.mismatches++; report.first_mismatch ??= { record: i, ours: a.rejected ?? 'ok', reference: b.rejected ?? 'ok' } }
    continue
  }
  report.compared++
  report.positions += a.positions.length
  if (a.tags && b.tags) {
    // Scid's PGN export writes names in Latin-1 and '?' for what Latin-1
    // cannot hold: such values are compared on their ASCII letters only.
    const ascii = (v) => v.replace(/[^\x20-\x7e]|\?/g, '')
    const ta = new Map(a.tags), tb = new Map(b.tags)
    for (const [k, v] of tb) {
      const w = ta.get(k)
      if (w === v) continue
      if (w !== undefined && ascii(w) === ascii(v)) { report.tags_lossy_at_reference = (report.tags_lossy_at_reference ?? 0) + 1; continue }
      report.tag_mismatches = (report.tag_mismatches ?? 0) + 1
      report.first_tag_mismatch ??= { record: i, tag: k, ours: w ?? null, reference: v }
    }
    for (const k of ta.keys()) if (!tb.has(k)) { report.tag_mismatches = (report.tag_mismatches ?? 0) + 1; report.first_tag_mismatch ??= { record: i, tag: k, ours: ta.get(k), reference: null } }
  }
  if (JSON.stringify(a.positions) !== JSON.stringify(b.positions) || JSON.stringify(a.san) !== JSON.stringify(b.san)) {
    report.mismatches++
    report.first_mismatch ??= { record: i, ours: a.san.length, reference: b.san.length }
  }
}
report.status = report.ours === report.reference && report.mismatches === 0 && !report.tag_mismatches && report.compared > 0 ? 'PASS' : 'FAIL'
console.log(JSON.stringify(report))
