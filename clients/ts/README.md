# gpv-client

HTTP client of GP-V, the chess game database engine, for Node (20 or
later) and browsers. ESM, no dependency.

```js
import { connect } from "gpv-client";

const db = await connect("http://127.0.0.1:8787", { token });
for await (const row of db.rows('games where white ~ "carlsen"')) console.log(row.version);
```

`db.language()` describes the query language (conditions, examples) and
`db.content()` what the base holds.

Identifiers and counters are `bigint`. Never ship a token in JavaScript
served to browsers. Documentation: <https://github.com/s-geffroy/gpv>.
License: MIT OR Apache-2.0.
