# Usage: scid5 mk.tcl BASE FILE.pgn -- cree BASE au format SCID5 (si5) et y importe FILE.pgn
set base [sc_base create SCID5 [lindex $argv 0]]
puts "created $base"
puts "import: [sc_base import $base [lindex $argv 1]]"
puts "games: [sc_base numGames $base]"
sc_base close $base
exit 0
