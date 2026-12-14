/**
 * HTTP client of GP-V (SDK04, S3.9): one TypeScript source, compiled to
 * ESM with type declarations, for Node (>= 20) and modern browsers.
 * Contract: docs/HTTP.md. Same operations as the Python package `gpv`.
 *
 * - Identifiers and counters travel as decimal strings (A04); this client
 *   turns those the server lists in `int64_fields` into `bigint`, never a
 *   rounded `number`.
 * - Every call takes an optional `AbortSignal`; a timeout applies too.
 * - Safe calls (reads, queries) are retried at most twice on a transport
 *   failure or an overloaded server; writes are never replayed.
 * - The token is the caller's: it is sent in `Authorization` only, and
 *   must not be shipped in JavaScript served to browsers.
 */

/** Error codes: those of the API (docs/HTTP.md §3), plus client-side ones. */
export type ErrorCode =
  | "invalid" | "syntax" | "cursor" | "unauthorized" | "forbidden" | "method_not_allowed" | "read_only"
  | "not_found" | "locked" | "stale" | "conflict" | "too_large" | "budget"
  | "overloaded" | "shutting_down" | "timeout" | "disk_full" | "integrity"
  | "corrupt" | "format_version" | "overflow" | "io" | "internal"
  | "transport" | "aborted" | "client_timeout" | "incompatible";

export class GpvError extends Error {
  /** Error code. */
  readonly code: ErrorCode;
  /** HTTP status, 0 when nothing was answered. */
  readonly status: number;
  /** GPV_* status of gpv.h when the engine failed. */
  readonly engineStatus?: number;

  constructor(code: ErrorCode, message: string, status = 0, engineStatus?: number) {
    super(message);
    this.name = "GpvError";
    this.code = code;
    this.status = status;
    if (engineStatus !== undefined) this.engineStatus = engineStatus;
  }
}

export interface ConnectOptions {
  /** Bearer token of scope read, import or admin. */
  token?: string;
  /** Time limit of each call, in milliseconds (default 150 000). */
  timeoutMs?: number;
  /** Fetch implementation (default: the global one). */
  fetch?: typeof fetch;
}

export interface CallOptions {
  signal?: AbortSignal;
}

export interface QueryOptions extends CallOptions {
  after?: string;
  reference?: boolean;
  budget?: bigint | number;
  partial?: boolean;
  certify?: boolean;
  /** `sample` (default): 32 versions replayed on their record; `none`: none; `full`: the whole query again without index (K22). */
  verify?: "none" | "sample" | "full";
  seed?: bigint | number;
  unknown?: boolean;
}

export interface Row {
  game: bigint;
  version: bigint;
  ply?: number;
  san?: string;
  [key: string]: unknown;
}

/** What an answer proves (docs/VQL.md §3.6 bis). */
export interface Certificate {
  domain: bigint;
  /** Versions that could match but lack the data to decide; null: not counted. */
  unknown: bigint | null;
  /** The whole query has no row (true), has rows (false), or this page does not tell (null). */
  empty: boolean | null;
  /**
   * `certain`: the answer holds for the whole base (no row and `certain`
   * means no game matches); `uncertain`: `unknown` versions could match;
   * `not_counted`: unknown versions not counted; `partial`: this page
   * alone does not settle the query.
   */
  certainty: "certain" | "uncertain" | "not_counted" | "partial";
  /** The check applied (K22). */
  verification: "none" | "sample" | "full";
  verdict: string;
  [key: string]: unknown;
}

/** One value of `count … by KEY` (docs/VQL.md §3.6 ter). */
export interface Group {
  /** The value; `?` where it is unknown. */
  key: string;
  count: bigint;
  games: bigint;
}

export interface Page {
  generation: bigint;
  rows: Row[];
  count?: bigint;
  /** `count … by KEY`: largest groups first, at most `limit`. */
  groups?: Group[];
  groups_total?: bigint;
  next: string | null;
  certificate?: Certificate;
  [key: string]: unknown;
}

export interface ImportOptions extends CallOptions {
  origin?: string;
  partial?: boolean;
  keepPrefix?: boolean;
}

export interface ExportOptions extends CallOptions {
  /** `games` (default): one row per game; `moves`: one row per main-line half-move. */
  table?: "games" | "moves";
  /** `parquet` (default, Zstandard) or `arrow` (IPC stream). */
  format?: "parquet" | "arrow";
}

export interface CurateOptions extends CallOptions {
  /** Operator identifier, not a name. */
  author: string;
  reason?: string;
  /** Generation the operation was prepared on (default: current). */
  expected?: bigint | number;
}

type Json = null | boolean | number | string | bigint | Json[] | { [k: string]: Json };

const SAFE_RETRIES = 2;

function sleep(ms: number, signal?: AbortSignal): Promise<void> {
  return new Promise((resolve, reject) => {
    const t = setTimeout(resolve, ms);
    signal?.addEventListener("abort", () => {
      clearTimeout(t);
      reject(new GpvError("aborted", "aborted"));
    }, { once: true });
  });
}

/** A connection to a GP-V server. Create it with {@link connect}. */
export class Client {
  readonly url: string;
  #token: string | undefined;
  #timeoutMs: number;
  #fetch: typeof fetch;
  #int64: Set<string> = new Set();
  #version: Record<string, Json> = {};

  /** @internal use {@link connect} */
  constructor(url: string, options: ConnectOptions = {}) {
    this.url = url.replace(/\/+$/, "");
    this.#token = options.token;
    this.#timeoutMs = options.timeoutMs ?? 150_000;
    this.#fetch = options.fetch ?? globalThis.fetch.bind(globalThis);
  }

  /** @internal */
  async init(options: CallOptions = {}): Promise<this> {
    const v = (await this.#call("GET", "/v1/version", { safe: true, signal: options.signal })) as Record<string, Json>;
    if (typeof v.api !== "string" || !v.api.startsWith("1.")) {
      throw new GpvError("incompatible", `server API ${String(v.api)}: this client speaks 1.x`);
    }
    this.#version = v;
    this.#int64 = new Set(Array.isArray(v.int64_fields) ? (v.int64_fields as string[]) : []);
    return this;
  }

  toString(): string {
    return `gpv.Client(${this.url})`;
  }

  #restore(v: unknown, wide = false): Json {
    if (Array.isArray(v)) return v.map((x) => this.#restore(x, wide));
    if (v !== null && typeof v === "object") {
      const out: { [k: string]: Json } = {};
      for (const [k, x] of Object.entries(v)) out[k] = this.#restore(x, this.#int64.has(k));
      return out;
    }
    if (wide && typeof v === "string" && /^[0-9]+$/.test(v)) return BigInt(v);
    return v as Json;
  }

  async #call(
    method: string,
    path: string,
    o: { body?: BodyInit; ctype?: string; safe?: boolean; raw?: boolean; signal?: AbortSignal | undefined } = {},
  ): Promise<unknown> {
    const headers: Record<string, string> = { Accept: "application/json" };
    if (this.#token) headers.Authorization = `Bearer ${this.#token}`;
    if (o.ctype) headers["Content-Type"] = o.ctype;
    const attempts = 1 + (o.safe ? SAFE_RETRIES : 0);
    for (let attempt = 0; ; attempt++) {
      const timeout = AbortSignal.timeout(this.#timeoutMs);
      const signal = o.signal ? AbortSignal.any([o.signal, timeout]) : timeout;
      let r: Response;
      try {
        r = await this.#fetch(this.url + path, { method, headers, body: o.body ?? null, signal });
      } catch (e) {
        if (o.signal?.aborted) throw new GpvError("aborted", "aborted by the caller");
        if (timeout.aborted) throw new GpvError("client_timeout", `${method} ${path}: no answer within ${this.#timeoutMs} ms`);
        if (attempt + 1 < attempts) {
          await sleep(500 * (attempt + 1), o.signal);
          continue;
        }
        throw new GpvError("transport", `${method} ${path}: ${(e as Error).message}`);
      }
      if (r.ok) {
        if (o.raw) return new Uint8Array(await r.arrayBuffer());
        return this.#restore(JSON.parse(await r.text()));
      }
      const text = await r.text();
      if (r.status === 503 && attempt + 1 < attempts) {
        await sleep(Math.min(Number(r.headers.get("Retry-After") ?? 1) || 1, 5) * 1000, o.signal);
        continue;
      }
      let code: ErrorCode = "internal";
      let message = `HTTP ${r.status}`;
      let engine: number | undefined;
      try {
        const e = JSON.parse(text).error;
        code = e.code;
        message = e.message;
        engine = e.engine_status;
      } catch {
        /* not a GP-V error body */
      }
      throw new GpvError(code, message, r.status, engine);
    }
  }

  #post(path: string, obj: unknown, o: CallOptions & { safe?: boolean } = {}): Promise<unknown> {
    return this.#call("POST", path, {
      body: JSON.stringify(obj, (_k, v) => (typeof v === "bigint" ? v.toString() : v)),
      ctype: "application/json",
      safe: o.safe ?? false,
      signal: o.signal,
    });
  }

  /** Versions, capabilities and limits of the server (as read at connection). */
  get serverVersion(): Readonly<Record<string, Json>> {
    return this.#version;
  }

  stat(o: CallOptions = {}): Promise<Record<string, Json>> {
    return this.#call("GET", "/v1/stats", { safe: true, signal: o.signal }) as Promise<Record<string, Json>>;
  }

  /** What the base holds: games, dates, results, and the data games give. */
  content(o: CallOptions = {}): Promise<Record<string, Json>> {
    return this.#call("GET", "/v1/content", { safe: true, signal: o.signal }) as Promise<Record<string, Json>>;
  }

  /** VQL described by the engine: rules, conditions, examples, grammar. */
  language(o: CallOptions = {}): Promise<Record<string, Json>> {
    return this.#call("GET", "/v1/language", { safe: true, signal: o.signal }) as Promise<Record<string, Json>>;
  }

  async generation(o: CallOptions = {}): Promise<bigint> {
    return (await this.stat(o)).generation as bigint;
  }

  /** Runs a VQL query (string) or GP-V-IR (object): one page. */
  query(text: string | object, o: QueryOptions = {}): Promise<Page> {
    const body: Record<string, unknown> = typeof text === "string" ? { query: text } : { ir: text };
    if (o.after !== undefined) body.after = o.after;
    if (o.budget !== undefined) body.budget = BigInt(o.budget).toString();
    if (o.seed !== undefined) body.seed = BigInt(o.seed).toString();
    for (const k of ["reference", "partial", "certify", "unknown"] as const) if (o[k]) body[k] = true;
    if (o.verify !== undefined) body.verify = o.verify;
    return this.#post("/v1/query", body, { safe: true, signal: o.signal }) as Promise<Page>;
  }

  /** Every row of a query, page after page (memory bounded by one page). */
  async *rows(text: string | object, o: QueryOptions = {}): AsyncGenerator<Row> {
    let after = o.after;
    for (;;) {
      const page = await this.query(text, { ...o, ...(after !== undefined ? { after } : {}) });
      yield* page.rows;
      if (!page.next) return;
      after = page.next;
    }
  }

  /** Bytes of a stored version, as acquired (PGN). */
  game(version: bigint | number, o: CallOptions = {}): Promise<Uint8Array> {
    return this.#call("GET", `/v1/versions/${BigInt(version)}/pgn`, { safe: true, raw: true, signal: o.signal }) as Promise<Uint8Array>;
  }

  /**
   * Games or moves of a `games` query, as Parquet or an Arrow IPC stream
   * (K29): the file's bytes, to read with a Parquet or Arrow library. What
   * is computed from them outside GP-V carries no certificate. Bounded by
   * the server (`limits.export_bytes`, `too_large` beyond).
   */
  export(query = "games", o: ExportOptions = {}): Promise<Uint8Array> {
    return this.#call("POST", "/v1/export", {
      body: JSON.stringify({ query, table: o.table ?? "games", format: o.format ?? "parquet" }),
      ctype: "application/json",
      safe: true,
      raw: true,
      signal: o.signal,
    }) as Promise<Uint8Array>;
  }

  /** Imports a PGN source (text, bytes, plain or zstd), then publishes. */
  importPgn(data: string | Uint8Array, o: ImportOptions = {}): Promise<Record<string, Json>> {
    const bytes = typeof data === "string" ? new TextEncoder().encode(data) : data;
    const q = new URLSearchParams();
    if (o.origin) q.set("origin", o.origin);
    if (o.partial) q.set("partial", "true");
    if (o.keepPrefix) q.set("keep_prefix", "true");
    const zstd = bytes[0] === 0x28 && bytes[1] === 0xb5 && bytes[2] === 0x2f && bytes[3] === 0xfd;
    const qs = q.toString();
    return this.#call("POST", "/v1/import" + (qs ? `?${qs}` : ""), {
      body: bytes as Uint8Array<ArrayBuffer>,
      ctype: zstd ? "application/zstd" : "application/x-chess-pgn",
      signal: o.signal,
    }) as Promise<Record<string, Json>>;
  }

  /** Applies one curation operation (scope admin). */
  async curate(op: object, o: CurateOptions): Promise<Record<string, Json>> {
    const expected = o.expected ?? (await this.generation(o));
    return this.#post("/v1/curate", { expected: BigInt(expected), op, author: o.author, reason: o.reason ?? "" }, o) as Promise<
      Record<string, Json>
    >;
  }

  verify(o: CallOptions = {}): Promise<Record<string, Json>> {
    return this.#call("POST", "/v1/admin/verify", { safe: true, signal: o.signal }) as Promise<Record<string, Json>>;
  }

  /** Backup into the server's backup directory under `name` (scope admin). */
  backup(name: string, o: CallOptions = {}): Promise<Record<string, Json>> {
    return this.#post("/v1/admin/backup", { name }, o) as Promise<Record<string, Json>>;
  }
}

/** Connects to a GP-V server and reads its version and capabilities. */
export function connect(url: string, options: ConnectOptions & CallOptions = {}): Promise<Client> {
  return new Client(url, options).init(options);
}
