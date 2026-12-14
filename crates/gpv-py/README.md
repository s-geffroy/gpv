# gpv

Python binding of GP-V, the chess game database engine. The same methods
work on a local base (native module) and on a GP-V server (HTTP client).

```python
import gpv

gpv.create("games")
with gpv.open("games", write=True) as db:
    db.import_file("games.pgn")
    page = db.query('games where white ~ "carlsen" limit 10')

with gpv.connect("http://127.0.0.1:8787", token=TOKEN) as db:
    print(db.query("count games")["count"])
```

`db.language()` describes the query language (conditions, examples) and
`db.content()` what the base holds.

`to_arrow()` needs `pyarrow`; nothing else does. Documentation:
<https://github.com/s-geffroy/gpv>. License: MIT OR Apache-2.0.
