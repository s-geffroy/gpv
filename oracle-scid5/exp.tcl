# Usage: scid5 exp.tcl BASE OUT.pgn -- ouvre BASE (SCID5) et exporte toutes ses parties en PGN,
# avec commentaires et variantes. Script GP-V : n'utilise que les commandes publiques de Scid.
proc ::progressCallBack {args} {}
set base [sc_base open SCID5 [lindex $argv 0]]
catch {sc_base switch $base}
if {[catch {sc_base export filter PGN [lindex $argv 1] -comments 1 -variations 1} r]} { puts "export error: $r"; exit 1 }
puts "exported [sc_base numGames $base]"
sc_base close $base
exit 0
