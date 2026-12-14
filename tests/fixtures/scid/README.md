# SCID 4 test base

`edge.pgn` was written for GP-V (hand-made edge cases: nested variations,
comments, NAGs, FEN starts, en passant, promotions and underpromotions,
castling, a main-line null move, non-ASCII names, extra tags).

`edge.si4`, `edge.sn4` and `edge.sg4` are the base Scid 4.7.4 (Debian
package `scid` 1:4.7.4+dfsg1-2.1, run as a separate process in the
`oracle-scid` image) produced from `edge.pgn`, with:

    tkscid work/scid/mk.tcl db/edge in/edge.pgn

They are test data produced by a tool; no Scid code is part of GP-V.

`fenstd.*`: two games whose FEN is (or follows from) the standard start.
Scid stores the FEN and numbers the pieces in FEN reading order, not in
the fixed order of a game without FEN (`1.a4` is piece 12).

`edge.si5`, `edge.sn5`, `edge.sg5`: the same `edge.pgn` imported by Scid 5.2
(official Linux binary, image `oracle-scid5`) into a base created with
`sc_base create SCID5`. The `.sg5` is byte-identical to `edge.sg4`.
