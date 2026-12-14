// Independent oracle (spec v2.1, G0/G1): chess.js 1.4.0 (BSD-2-Clause, a rules
// library distinct from the engine's cozy-chess) generates seeded random
// games; the new core must give the same positions (4 FEN fields) and the
// same canonical SAN for every ply.
// Usage: node tools/oracle/chessjs.mjs GPV_BINARY OUT_DIR [GAMES] [SEED]
import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import { mkdirSync, writeFileSync, existsSync } from 'node:fs'
import { join } from 'node:path'
import { Chess } from 'chess.js'

const [binary, outDir, gamesArg = '2000', seedArg = '20261203'] = process.argv.slice(2)
if (!binary || !outDir) throw new Error('usage: node chessjs.mjs GPV OUT_DIR [GAMES] [SEED]')
if (existsSync(outDir)) throw new Error('OUT_DIR must be new: ' + outDir)
mkdirSync(outDir, { recursive: true })
let state = Number(seedArg) >>> 0
const random = () => { state = (Math.imul(state, 1664525) + 1013904223) >>> 0; return state / 2 ** 32 }

const games = []
const expected = []
const stats = { plies: 0, captures: 0, ep: 0, castles: 0, promotions: 0, underpromotions: 0, checks: 0, mates: 0 }
for (let g = 0; g < Number(gamesArg); g++) {
  const chess = new Chess()
  chess.setHeader('Event', 'Oracle ' + g)
  const fens = [chess.fen().split(' ').slice(0, 4).join(' ')]
  const sans = []
  const maxPlies = 40 + Math.floor(random() * 360)
  while (!chess.isGameOver() && sans.length < maxPlies) {
    const moves = chess.moves({ verbose: true })
    // Bias towards special moves so they are well represented.
    const special = moves.filter((m) => m.isPromotion() || m.isEnPassant() || m.isKingsideCastle() || m.isQueensideCastle())
    const pool = special.length && random() < 0.5 ? special : moves
    const move = pool[Math.floor(random() * pool.length)]
    chess.move(move)
    sans.push(move.san)
    fens.push(chess.fen().split(' ').slice(0, 4).join(' '))
    stats.plies++
    if (move.isCapture()) stats.captures++
    if (move.isEnPassant()) stats.ep++
    if (move.isKingsideCastle() || move.isQueensideCastle()) stats.castles++
    if (move.isPromotion()) { stats.promotions++; if (move.promotion !== 'q') stats.underpromotions++ }
    if (move.san.endsWith('+')) stats.checks++
    if (move.san.endsWith('#')) stats.mates++
  }
  games.push(chess.pgn())
  expected.push({ fens, sans })
}
const pgn = join(outDir, 'corpus.pgn')
writeFileSync(pgn, games.join('\n\n') + '\n')
const output = execFileSync(binary, ['positions', pgn, '--strict'], { encoding: 'utf8', maxBuffer: 1 << 30 })
const lines = output.trim().split('\n').map((l) => JSON.parse(l))
assert.equal(lines.length, expected.length, 'record count')
let positions = 0
lines.forEach((line, g) => {
  assert.equal(line.rejected, undefined, `game ${g} rejected: ${line.rejected}`)
  assert.deepEqual(line.positions, expected[g].fens, `positions of game ${g}`)
  assert.deepEqual(line.san, expected[g].sans, `SAN of game ${g}`)
  positions += line.positions.length
})
const report = { status: 'PASS', oracle: 'chess.js 1.4.0', seed: Number(seedArg), games: lines.length, positions, ...stats }
writeFileSync(join(outDir, 'report.json'), JSON.stringify(report, null, 2) + '\n')
console.log(JSON.stringify(report))
