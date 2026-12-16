//! Safe host layer shared by the C ABI and the Python binding (S3.8):
//! one handle type, one registry, one set of status codes and one JSON
//! form for options and results. The C functions and the Python methods
//! only convert arguments.

use std::collections::HashMap;
use std::mem::ManuallyDrop;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, OnceLock, RwLock, RwLockReadGuard, RwLockWriteGuard, TryLockError};

use gpv_core::catalog::{ImportPolicy, SourceMeta, VersionId};
use gpv_core::curation::{Actor, CurationOp};
use gpv_core::explorer::{ExploreError, ExploreOptions};
use gpv_core::store::package::PackOptions;
use gpv_core::store::{Base, StoreError, StorePolicy};
use gpv_core::vql::exec::{Budget, Options};
use gpv_core::vql::{Query, VqlError};
use serde::Deserialize;
use serde_json::{Value, json};

/// Status codes (the `GPV_*` constants of `gpv.h`).
pub mod code {
    /// Success.
    pub const OK: i32 = 0;
    /// Invalid argument, operation or option.
    pub const INVALID: i32 = 1;
    /// Input/output error.
    pub const IO: i32 = 2;
    /// Corrupted base (never repaired silently).
    pub const CORRUPT: i32 = 3;
    /// Unsupported format version.
    pub const VERSION: i32 = 4;
    /// Another writer holds the base.
    pub const LOCKED: i32 = 5;
    /// Prepared on a generation that is no longer current.
    pub const STALE: i32 = 6;
    /// A uniqueness policy refused the operation.
    pub const CONFLICT: i32 = 7;
    /// Not enough free disk space; nothing was written.
    pub const DISK_FULL: i32 = 8;
    /// An identifier counter would overflow.
    pub const OVERFLOW: i32 = 9;
    /// VQL syntax error.
    pub const SYNTAX: i32 = 10;
    /// Cursor of another query or generation.
    pub const CURSOR: i32 = 11;
    /// Query budget exhausted, partial result not requested.
    pub const BUDGET: i32 = 12;
    /// Two ways of answering disagree (S3.7b).
    pub const INTEGRITY: i32 = 13;
    /// Stopped through a cancellation flag.
    pub const CANCELLED: i32 = 14;
    /// No such object.
    pub const NOT_FOUND: i32 = 15;
    /// A required pointer was null.
    pub const NULL: i32 = 16;
    /// A string was not valid UTF-8.
    pub const UTF8: i32 = 17;
    /// Handle opened by another process (before a `fork()`).
    pub const FORKED: i32 = 18;
    /// A panic was caught; the handle may be unusable.
    pub const PANIC: i32 = 19;
}

/// A failure: status code and message.
#[derive(Debug)]
pub struct Fail {
    /// One of [`code`].
    pub code: i32,
    /// Message, without personal data beyond what the request carried.
    pub message: String,
}

impl Fail {
    /// A failure.
    pub fn new(code: i32, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

impl From<StoreError> for Fail {
    fn from(e: StoreError) -> Self {
        let c = match &e {
            StoreError::Io(_) => code::IO,
            StoreError::Corrupt(_) => code::CORRUPT,
            StoreError::Version(_) => code::VERSION,
            StoreError::Locked => code::LOCKED,
            StoreError::Overflow(_) => code::OVERFLOW,
            StoreError::Stale { .. } => code::STALE,
            StoreError::Conflict(_) => code::CONFLICT,
            StoreError::DiskFull { .. } => code::DISK_FULL,
            _ => code::INVALID,
        };
        Self::new(c, e.to_string())
    }
}

impl From<VqlError> for Fail {
    fn from(e: VqlError) -> Self {
        let c = match &e {
            VqlError::Syntax { .. } => code::SYNTAX,
            VqlError::Cursor(_) => code::CURSOR,
            VqlError::Budget(_) => code::BUDGET,
            VqlError::Integrity(_) => code::INTEGRITY,
            VqlError::Cancelled => code::CANCELLED,
            VqlError::Store(_) => code::IO,
            VqlError::Internal(_) => code::PANIC,
            _ => code::INVALID,
        };
        Self::new(c, e.to_string())
    }
}

impl From<serde_json::Error> for Fail {
    fn from(e: serde_json::Error) -> Self {
        Self::new(code::INVALID, format!("JSON: {e}"))
    }
}

/// Per-process registry of open bases: path → (readers, writer).
/// POSIX locks belong to the process: the registry refuses a second
/// writer handle itself instead of relying on the file lock.
fn registry() -> &'static Mutex<HashMap<PathBuf, (u32, bool)>> {
    static R: OnceLock<Mutex<HashMap<PathBuf, (u32, bool)>>> = OnceLock::new();
    R.get_or_init(|| Mutex::new(HashMap::new()))
}

fn register(key: &Path, writer: bool) -> Result<(), Fail> {
    let mut r = registry()
        .lock()
        .map_err(|_| Fail::new(code::PANIC, "registry poisoned"))?;
    let entry = r.entry(key.to_path_buf()).or_insert((0, false));
    if writer {
        if entry.1 {
            return Err(Fail::new(
                code::LOCKED,
                "this process already holds the writer of this base",
            ));
        }
        entry.1 = true;
    } else {
        entry.0 = entry.0.saturating_add(1);
    }
    Ok(())
}

fn unregister(key: &Path, writer: bool) {
    if let Ok(mut r) = registry().lock()
        && let Some(entry) = r.get_mut(key)
    {
        if writer {
            entry.1 = false;
        } else {
            entry.0 = entry.0.saturating_sub(1);
        }
        if *entry == (0, false) {
            r.remove(key);
        }
    }
}

/// An open base. Reads take a shared lock, writes an exclusive one.
pub struct Handle {
    pid: u32,
    key: PathBuf,
    writer: bool,
    // Not dropped in a forked child: dropping would release the lock
    // the parent holds (see `Drop`).
    base: ManuallyDrop<RwLock<Base>>,
    /// Last [`Handle::content`], with its generation: computed once per
    /// generation (about a second per million games).
    content: Mutex<Option<(u64, Value)>>,
}

impl Drop for Handle {
    fn drop(&mut self) {
        if self.pid == std::process::id() {
            unregister(&self.key, self.writer);
            // SAFETY: `base` is dropped once, here, and never used again.
            unsafe { ManuallyDrop::drop(&mut self.base) };
        }
        // In a forked child the base is leaked: its lock file descriptor
        // is shared with the parent, which still holds the lock.
    }
}

/// VQL described for a program that discovers it. Needs no base.
#[must_use]
pub fn language() -> Value {
    gpv_core::vql::describe::language()
}

/// Creates an empty base in directory `path`.
///
/// # Errors
/// Already a base, I/O, randomness.
pub fn create(path: &str) -> Result<(), Fail> {
    let mut id = [0_u8; 16];
    getrandom::fill(&mut id).map_err(|e| Fail::new(code::IO, format!("random: {e}")))?;
    Base::create(Path::new(path), id)?;
    Ok(())
}

/// Unpacks a portable package into the new directory `dest`.
///
/// # Errors
/// Invalid package, existing destination, I/O.
pub fn unpack(package: &str, dest: &str) -> Result<(), Fail> {
    Base::unpack(Path::new(package), Path::new(dest))?;
    Ok(())
}

fn parse_options<'a, T: Deserialize<'a> + Default>(s: Option<&'a str>) -> Result<T, Fail> {
    match s {
        Some(s) if !s.trim().is_empty() => serde_json::from_str(s).map_err(Fail::from),
        _ => Ok(T::default()),
    }
}

fn parse_hex32(s: &str) -> Option<[u8; 32]> {
    let s = s.trim();
    if s.len() != 64 {
        return None;
    }
    let mut out = [0_u8; 32];
    for (o, pair) in out.iter_mut().zip(s.as_bytes().chunks(2)) {
        *o = u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok()?;
    }
    Some(out)
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct ImportOptions {
    origin: Option<String>,
    partial: bool,
    keep_prefix: bool,
    batch_mib: Option<usize>,
}

fn import_policy(o: &ImportOptions) -> StorePolicy {
    let mut import = ImportPolicy {
        strict: !o.partial,
        ..ImportPolicy::default()
    };
    if o.keep_prefix {
        import.parse.illegal = gpv_core::pgn::game::IllegalMovePolicy::KeepPrefix;
    }
    let mut policy = StorePolicy {
        import,
        ..StorePolicy::default()
    };
    if let Some(m) = o.batch_mib {
        policy.batch_bytes = m.saturating_mul(1 << 20);
    }
    policy
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct QueryOptions {
    /// The text is GP-V-IR JSON, not VQL.
    ir: bool,
    after: Option<String>,
    reference: bool,
    budget: Option<u64>,
    partial: bool,
    certify: bool,
    verify: Option<gpv_core::vql::Verify>,
    seed: Option<u64>,
    unknown: bool,
    /// Every row in one answer (`run_all`), no page limit.
    all: bool,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct PackageOptions {
    no_sources: bool,
    notice: Option<String>,
    /// Signing key, 64 hexadecimal digits.
    key_hex: Option<String>,
}

fn pack_options(o: &PackageOptions) -> Result<PackOptions, Fail> {
    let key = match &o.key_hex {
        Some(k) => Some(
            parse_hex32(k).ok_or_else(|| Fail::new(code::INVALID, "key: 64 hexadecimal digits"))?,
        ),
        None => None,
    };
    Ok(PackOptions {
        sources: !o.no_sources,
        notice: o.notice.clone(),
        key,
    })
}

impl Handle {
    /// Opens a base (a directory, or a portable package for reading).
    ///
    /// # Errors
    /// Missing base, another writer (in this process or another), I/O.
    pub fn open(path: &str, writer: bool) -> Result<Self, Fail> {
        let key =
            std::fs::canonicalize(path).map_err(|e| Fail::new(code::IO, format!("{path}: {e}")))?;
        register(&key, writer)?;
        let opened = if writer {
            Base::open_writer(&key)
        } else {
            Base::open(&key)
        };
        match opened {
            Ok(base) => Ok(Self {
                pid: std::process::id(),
                key,
                writer,
                base: ManuallyDrop::new(RwLock::new(base)),
                content: Mutex::new(None),
            }),
            Err(e) => {
                unregister(&key, writer);
                Err(e.into())
            }
        }
    }

    /// Whether this handle is the writer.
    #[must_use]
    pub const fn is_writer(&self) -> bool {
        self.writer
    }

    fn check(&self) -> Result<(), Fail> {
        if self.pid == std::process::id() {
            Ok(())
        } else {
            Err(Fail::new(
                code::FORKED,
                "handle opened by another process: open the base again after fork()",
            ))
        }
    }

    fn read(&self) -> Result<RwLockReadGuard<'_, Base>, Fail> {
        self.check()?;
        self.base
            .read()
            .map_err(|_| Fail::new(code::PANIC, "handle poisoned by an earlier panic"))
    }

    fn write(&self) -> Result<RwLockWriteGuard<'_, Base>, Fail> {
        self.check()?;
        if !self.writer {
            return Err(Fail::new(code::INVALID, "handle opened for reading"));
        }
        self.base
            .write()
            .map_err(|_| Fail::new(code::PANIC, "handle poisoned by an earlier panic"))
    }

    /// Current generation.
    ///
    /// # Errors
    /// Forked or poisoned handle.
    pub fn generation(&self) -> Result<u64, Fail> {
        Ok(self.read()?.generation())
    }

    /// Whether the handle can serve, without ever waiting: a lock held by
    /// a long write (import, compaction) or a backup means busy, not
    /// unready. Only a forked or poisoned handle is unready (review
    /// 2026-12-10, SRE-1: a probe must not block on the base lock).
    ///
    /// # Errors
    /// Forked or poisoned handle.
    pub fn ready(&self) -> Result<(), Fail> {
        self.check()?;
        match self.base.try_read() {
            Ok(_) | Err(TryLockError::WouldBlock) => Ok(()),
            Err(TryLockError::Poisoned(_)) => Err(Fail::new(
                code::PANIC,
                "handle poisoned by an earlier panic",
            )),
        }
    }

    /// Statistics.
    ///
    /// # Errors
    /// Forked handle, I/O.
    pub fn stat(&self) -> Result<Value, Fail> {
        Ok(serde_json::to_value(self.read()?.stats()?)?)
    }

    /// What the base holds: games, dates, results, data given.
    ///
    /// # Errors
    /// Forked handle, base without facts, corruption.
    pub fn content(&self) -> Result<Value, Fail> {
        let base = self.read()?;
        // Held while computing: simultaneous calls share one computation.
        let mut last = self
            .content
            .lock()
            .map_err(|_| Fail::new(code::PANIC, "content: an earlier call panicked"))?;
        if let Some((generation, content)) = &*last
            && *generation == base.generation()
        {
            return Ok(content.clone());
        }
        let content = serde_json::to_value(base.content()?)?;
        *last = Some((base.generation(), content.clone()));
        Ok(content)
    }

    /// Full verification: problems are data, not a failure.
    ///
    /// # Errors
    /// Forked handle, I/O.
    /// Full compaction (T04, FIN04): every segment merged into one, as
    /// one generation; identities and results unchanged. Holds the write
    /// lock: reads wait while it runs.
    ///
    /// # Errors
    /// Reader handle, disk space (FIN10), I/O.
    pub fn compact(&self) -> Result<Value, Fail> {
        let mut base = self.write()?;
        let before = base.segment_sizes().len();
        let entry = base.compact(None)?;
        Ok(json!({
            "generation": entry.generation,
            "inputs": entry.inputs,
            "output": entry.output,
            "input_bytes": entry.input_bytes,
            "output_bytes": entry.output_bytes,
            "segments_before": before,
            "segments_after": base.segment_sizes().len(),
        }))
    }

    /// Collection of the files no retained generation references (T04,
    /// FIN10): segments replaced by a compaction, unreferenced sources and
    /// manifests, `tmp/`. The `keep` most recent generations are retained
    /// (at least 1). Without `remove`, only reports what would go.
    ///
    /// # Errors
    /// Reader handle, `keep` of 0, unreadable retained manifest, I/O.
    pub fn collect(&self, keep: u64, remove: bool) -> Result<Value, Fail> {
        if keep == 0 {
            return Err(Fail::new(code::INVALID, "keep must be at least 1"));
        }
        let mut base = self.write()?;
        let c = base.collect(keep, remove)?;
        Ok(json!({
            "generation": base.generation(),
            "keep": keep,
            "retained": c.retained,
            "files": c.files.len(),
            "bytes": c.bytes,
            "by_dir": c.by_dir,
            "removed": c.removed,
            "first": c.files.iter().take(10).collect::<Vec<_>>(),
        }))
    }

    /// Builds the pre-aggregated totals of the counts (S4) from the
    /// pre-computed facts, as a new build. Reads wait.
    ///
    /// # Errors
    /// Reader handle, facts not covered (reindex first), disk space, I/O.
    pub fn aggregate(&self) -> Result<Value, Fail> {
        let mut base = self.write()?;
        let started = std::time::Instant::now();
        let report = base.build_aggregates()?;
        Ok(json!({
            "aggregate": report,
            "generation": base.generation(),
            "seconds": started.elapsed().as_secs_f64(),
        }))
    }

    /// Builds the indexes the base lacks (an older base, or one written
    /// before a new index, such as the plies of S4), by batches of
    /// versions; already covered indexes are skipped. Reads wait.
    ///
    /// # Errors
    /// Reader handle, disk space, I/O.
    pub fn reindex(&self) -> Result<Value, Fail> {
        let mut base = self.write()?;
        let started = std::time::Instant::now();
        let report = base.reindex(500_000)?;
        Ok(json!({
            "reindex": report,
            "generation": base.generation(),
            "seconds": started.elapsed().as_secs_f64(),
        }))
    }

    pub fn verify(&self) -> Result<Value, Fail> {
        let base = self.read()?;
        Ok(json!({
            "generation": base.generation(),
            "problems": base.verify()?,
            "leftovers": base.leftovers()?,
        }))
    }

    /// Online backup into the new directory `dest`.
    ///
    /// # Errors
    /// Existing destination, I/O.
    pub fn backup(&self, dest: &str) -> Result<Value, Fail> {
        self.check()?;
        // A read-only view of the last published generation, opened for
        // the copy: the copy (minutes on a large base) holds no lock of
        // this handle, so writes and reads go on meanwhile. A backup is a
        // snapshot even while the writer publishes and collects
        // (`store_backup.rs`); readers take no file lock (review
        // 2026-12-10, DATA-3).
        let view = Base::open(&self.key)?;
        Ok(serde_json::to_value(view.backup(Path::new(dest))?)?)
    }

    fn import_from(
        &self,
        input: impl std::io::Read,
        origin: Option<&str>,
        o: &ImportOptions,
    ) -> Result<Value, Fail> {
        let mut base = self.write()?;
        let before = base.journal().len();
        let meta = SourceMeta {
            origin: o
                .origin
                .clone()
                .or_else(|| origin.map(str::to_string))
                .unwrap_or_else(|| "memory".into()),
            ..SourceMeta::default()
        };
        let result = base.import(input, meta, &import_policy(o));
        // What was durable stays durable: the batch is published even
        // when the import failed, then the error is reported.
        base.flush()?;
        result?;
        // Head segments merged as after a curation operation (bounded
        // number of segments, hence of open files).
        base.housekeep();
        let operations = base.journal().get(before..).map_or(0, <[_]>::len);
        // Totals rebuilt when missing or lagging (S4); the import itself
        // is durable whatever happens here, so a failure is reported, not
        // raised.
        let aggregate = base.refresh_aggregates();
        let mut out = json!({
            "generation": base.generation(),
            "operations": operations,
            "stats": base.stats()?,
        });
        if let Some(m) = out.as_object_mut() {
            match aggregate {
                Ok(Some(report)) => {
                    m.insert("aggregate".into(), serde_json::to_value(report)?);
                }
                Ok(None) => {}
                Err(e) => {
                    m.insert("aggregate_error".into(), Value::String(e.to_string()));
                }
            }
            if let Some(e) = base.housekeeping_error() {
                m.insert("housekeeping_error".into(), Value::String(e.to_string()));
            }
        }
        Ok(out)
    }

    /// Imports a PGN source (plain or zstd) held in memory, then
    /// publishes. Options: `{"origin", "partial", "keep_prefix",
    /// "batch_mib"}`.
    ///
    /// # Errors
    /// Reader handle, bad options, rejected source (strict), I/O.
    pub fn import(&self, data: &[u8], options: Option<&str>) -> Result<Value, Fail> {
        let o: ImportOptions = parse_options(options)?;
        self.import_from(data, None, &o)
    }

    /// Imports a PGN file (plain or zstd), then publishes.
    ///
    /// # Errors
    /// As [`Self::import`], and the file's opening.
    pub fn import_file(&self, path: &str, options: Option<&str>) -> Result<Value, Fail> {
        let o: ImportOptions = parse_options(options)?;
        let f =
            std::fs::File::open(path).map_err(|e| Fail::new(code::IO, format!("{path}: {e}")))?;
        self.import_from(std::io::BufReader::new(f), Some(path), &o)
    }

    /// Runs a VQL query (or GP-V-IR with `"ir": true`): the page as JSON
    /// text (`docs/VQL.md` §3.6).
    ///
    /// # Errors
    /// Syntax, invalid query or cursor, budget, integrity, cancelled.
    pub fn query(
        &self,
        text: &str,
        options: Option<&str>,
        cancel: Option<Arc<AtomicBool>>,
    ) -> Result<String, Fail> {
        let o: QueryOptions = parse_options(options)?;
        let mut q: Query = if o.ir {
            gpv_core::vql::from_ir(text)?
        } else {
            // A syntax error is shown under its line with a caret (K15).
            gpv_core::vql::parse(text)
                .map_err(|e| Fail::new(code::SYNTAX, gpv_core::vql::pointed(text, &e)))?
        };
        if o.after.is_some() {
            q.after.clone_from(&o.after);
        }
        let opt = Options {
            reference: o.reference,
            budget: Budget {
                max_versions: o.budget,
                partial: o.partial,
            },
            certify: o.certify,
            verify: o.verify.unwrap_or_default(),
            seed: o.seed,
            list_unknown: o.unknown,
            cancel,
            fact_pass: None,
            columns: None,
        };
        let base = self.read()?;
        let page = if o.all {
            gpv_core::vql::exec::run_all(&base, &q, &opt)?
        } else {
            gpv_core::vql::exec::run(&base, &q, &opt)?
        };
        Ok(serde_json::to_string(&page)?)
    }

    /// For a reader: if another process (the writer) has published
    /// another generation (`CURRENT` names another manifest), opens the
    /// base again at it and serves it from now on; calls in progress end on
    /// the view they started with. Returns the generation served. A writer,
    /// or a package, has nothing to follow.
    ///
    /// # Errors
    /// Forked or poisoned handle; the new generation does not open (the
    /// old view is kept).
    pub fn refresh(&self) -> Result<u64, Fail> {
        let served = self.read()?.generation();
        if self.writer {
            return Ok(served);
        }
        let Ok(current) = std::fs::read_to_string(self.key.join("CURRENT")) else {
            return Ok(served);
        };
        if current.trim_end() == format!("MANIFEST-{served:020}") {
            return Ok(served);
        }
        // Opened outside the lock: queries go on meanwhile.
        let fresh = Base::open(&self.key)?;
        let generation = fresh.generation();
        let mut base = self
            .base
            .write()
            .map_err(|_| Fail::new(code::PANIC, "handle poisoned by an earlier panic"))?;
        *base = fresh;
        drop(base);
        if let Ok(mut c) = self.content.lock() {
            *c = None;
        }
        Ok(generation)
    }

    /// Lends the open base, read-only, to `f` (the exports of other crates,
    /// K29, so that this library carries none of their dependencies).
    ///
    /// # Errors
    /// Closed handle, handle opened by another process, poisoned lock.
    pub fn with_base<T>(&self, f: impl FnOnce(&Base) -> T) -> Result<T, Fail> {
        let base = self.read()?;
        Ok(f(&base))
    }

    /// The opening explorer of a position (EXP01, `docs/EXPLORER.md`):
    /// moves played from it with their statistics and the position after
    /// each, and reference games. `options`: JSON of `ExploreOptions`.
    ///
    /// # Errors
    /// Invalid FEN or options, corruption.
    pub fn explore(&self, fen: &str, options: Option<&str>) -> Result<Value, Fail> {
        let options: ExploreOptions = match options {
            Some(o) => serde_json::from_str(o)?,
            None => ExploreOptions::default(),
        };
        let base = self.read()?;
        let e = base.explore(fen, &options).map_err(|e| match e {
            ExploreError::Invalid(m) => Fail::new(code::INVALID, m),
            ExploreError::Store(s) => Fail::from(s),
        })?;
        Ok(serde_json::to_value(e)?)
    }

    /// Bytes of a stored version, as acquired.
    ///
    /// # Errors
    /// No such version, I/O.
    pub fn game(&self, version: u64) -> Result<Vec<u8>, Fail> {
        let base = self.read()?;
        let v = base
            .version(VersionId(version))?
            .ok_or_else(|| Fail::new(code::NOT_FOUND, format!("no version {version}")))?;
        Ok(base.version_bytes(&v)?)
    }

    /// Applies one curation operation (JSON of a journal operation)
    /// prepared on generation `expected`: the identifiers created and
    /// the new generation.
    ///
    /// # Errors
    /// Reader handle, stale generation, conflict, invalid operation.
    pub fn curate(
        &self,
        expected: u64,
        op: &str,
        author: &str,
        reason: &str,
    ) -> Result<Value, Fail> {
        let op: CurationOp = serde_json::from_str(op)?;
        let actor = Actor {
            author: author.to_string(),
            reason: reason.to_string(),
        };
        let mut base = self.write()?;
        let done = base.curate(expected, &op, &actor)?;
        let mut v = serde_json::to_value(done)?;
        if let Some(m) = v.as_object_mut() {
            m.insert("generation".into(), base.generation().into());
        }
        Ok(v)
    }

    /// Writes a portable package. Options: `{"no_sources", "notice",
    /// "key_hex"}`.
    ///
    /// # Errors
    /// Existing destination, bad key, I/O.
    pub fn package(&self, dest: &str, options: Option<&str>) -> Result<Value, Fail> {
        let o: PackageOptions = parse_options(options)?;
        let r = self.read()?.package(Path::new(dest), &pack_options(&o)?)?;
        Ok(serde_json::to_value(r)?)
    }

    /// Writes a signed delta from package `from` to this generation.
    ///
    /// # Errors
    /// As [`Self::package`], and an unrelated `from`.
    pub fn delta(&self, from: &str, dest: &str, options: Option<&str>) -> Result<Value, Fail> {
        let o: PackageOptions = parse_options(options)?;
        let r = self
            .read()?
            .delta(Path::new(from), Path::new(dest), &pack_options(&o)?)?;
        Ok(serde_json::to_value(r)?)
    }

    /// Applies a signed delta trusting the public key `trusted_hex`.
    ///
    /// # Errors
    /// Reader handle, bad signature or key, unrelated delta, I/O.
    pub fn apply_delta(&self, delta: &str, trusted_hex: &str) -> Result<Value, Fail> {
        let key = parse_hex32(trusted_hex)
            .ok_or_else(|| Fail::new(code::INVALID, "trusted key: 64 hexadecimal digits"))?;
        let r = self.write()?.apply_delta(Path::new(delta), &key)?;
        Ok(serde_json::to_value(r)?)
    }
}

/// Keys whose integer values are identifiers or counters that may exceed
/// 2^53 - 1 (A04, SDK07): the HTTP API sends them as decimal strings and
/// the clients convert them back. Every other integer of a result is in
/// [`SMALL_INT_KEYS`]; a test checks that no third kind appears.
pub const INT64_KEYS: &[&str] = &[
    "black_wins",
    "build",
    "bytes",
    "candidates",
    "cells",
    "count",
    "created",
    "delta",
    "domain",
    "draws",
    "ended",
    "estimate",
    "event",
    "examined",
    "excluded",
    "extra",
    "files",
    "game",
    "games",
    "generation",
    "generations",
    "groups_total",
    "inactive_versions",
    "input_bytes",
    "inputs",
    "keep",
    "link",
    "matched",
    "next_offset",
    "not_published_records",
    "observations",
    "occurrences",
    "operations",
    "output",
    "output_bytes",
    "performance_games",
    "player",
    "position_keys",
    "position_occurrences",
    "positions",
    "purged_records",
    "purges",
    "read",
    "rejected_records",
    "replayed",
    "retained",
    "seed",
    "segment_bytes",
    "segments",
    "segments_after",
    "segments_before",
    "setup",
    "source_bytes",
    "sources",
    "trajectories",
    "unknown",
    "unknown_dates",
    "unknown_versions",
    "variations",
    "version",
    "versions",
    "watermark",
    "white_wins",
];

/// Keys whose integers are small and bounded: sent as JSON numbers.
pub const SMALL_INT_KEYS: &[&str] = &[
    "ply",
    "checked",
    "confirmed",
    "lowest",
    "highest",
    // Explorer: ratings, their means and the performance.
    "mean",
    "white_elo",
    "black_elo",
    "performance",
];

/// Integers under [`INT64_KEYS`] (directly or inside arrays) become
/// decimal strings.
#[must_use]
pub fn stringify_ints(v: Value) -> Value {
    fn walk(v: Value, wide: bool) -> Value {
        match v {
            Value::Number(n) if wide && (n.is_u64() || n.is_i64()) => Value::String(n.to_string()),
            Value::Array(a) => Value::Array(a.into_iter().map(|x| walk(x, wide)).collect()),
            Value::Object(m) => Value::Object(
                m.into_iter()
                    .map(|(k, x)| {
                        let w = INT64_KEYS.contains(&k.as_str());
                        (k, walk(x, w))
                    })
                    .collect(),
            ),
            other => other,
        }
    }
    walk(v, false)
}

/// Keys holding an integer that is in neither list (empty when the lists
/// cover `v`): the guard of [`INT64_KEYS`].
#[must_use]
pub fn unlisted_int_keys(v: &Value) -> Vec<String> {
    fn walk(v: &Value, key: Option<&str>, out: &mut Vec<String>) {
        match v {
            Value::Number(n) if n.is_u64() || n.is_i64() => {
                let k = key.unwrap_or("");
                if !INT64_KEYS.contains(&k) && !SMALL_INT_KEYS.contains(&k) {
                    out.push(k.to_string());
                }
            }
            Value::Array(a) => a.iter().for_each(|x| walk(x, key, out)),
            Value::Object(m) => m.iter().for_each(|(k, x)| walk(x, Some(k), out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    walk(v, None, &mut out);
    out.sort();
    out.dedup();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A handle is shared between threads (reads in parallel).
    #[test]
    fn handle_is_send_and_sync() {
        fn check<T: Send + Sync>() {}
        check::<Handle>();
    }

    #[test]
    fn int64_strings() {
        let v = json!({"generation": 7, "rows": [{"game": 1, "version": 2, "ply": 3}],
            "certificate": {"unknown_versions": [4, 5], "sample": {"checked": 32, "seed": 9}},
            "name": "x", "score": 0.5});
        let s = stringify_ints(v.clone());
        assert_eq!(s["generation"], "7");
        assert_eq!(s["rows"][0]["game"], "1");
        assert_eq!(s["rows"][0]["ply"], 3);
        assert_eq!(s["certificate"]["unknown_versions"][1], "5");
        assert_eq!(s["certificate"]["sample"]["checked"], 32);
        assert_eq!(s["certificate"]["sample"]["seed"], "9");
        assert_eq!(s["score"], 0.5);
        assert!(unlisted_int_keys(&v).is_empty());
        assert_eq!(unlisted_int_keys(&json!({"mystery": 1})), vec!["mystery"]);
    }

    /// Many small imports (one per HTTP request) do not keep one segment
    /// each: the head is merged as after curation (EMFILE at 1 012
    /// segments on PGN Mentor, 5 December 2026).
    #[test]
    fn small_imports_keep_few_segments() {
        let dir = std::env::temp_dir().join(format!("gpv-host-merge-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.to_str().unwrap_or_default().to_string();
        create(&path).unwrap_or_else(|e| panic!("{}", e.message));
        let h = Handle::open(&path, true).unwrap_or_else(|e| panic!("{}", e.message));
        for i in 0..100 {
            let pgn = format!(
                "[White \"W{i}\"]\n[Black \"B\"]\n[Result \"1-0\"]\n\n1. e4 e5 2. Nf3 Nc6 {i}. 1-0\n"
            );
            let pgn = pgn.replace(&format!(" {i}. 1-0"), " 1-0");
            let out = h
                .import(pgn.as_bytes(), None)
                .unwrap_or_else(|e| panic!("{}", e.message));
            assert!(out.get("housekeeping_error").is_none(), "{out}");
        }
        let stats = h.stat().unwrap_or_else(|e| panic!("{}", e.message));
        let segments = stats["segments"].as_u64().unwrap_or(u64::MAX);
        assert!(segments <= 65, "{segments} segments after 100 imports");
        assert_eq!(stats["versions"].as_u64(), Some(100));
        let content = h.content().unwrap_or_else(|e| panic!("{}", e.message));
        assert_eq!(content["games"].as_u64(), Some(100));
        assert!(unlisted_int_keys(&content).is_empty(), "{content}");
        // Not kept past a change of the base.
        let pgn = b"[White \"New\"]\n[Black \"B\"]\n[Result \"0-1\"]\n\n1. d4 0-1\n";
        h.import(pgn, None)
            .unwrap_or_else(|e| panic!("{}", e.message));
        let content = h.content().unwrap_or_else(|e| panic!("{}", e.message));
        assert_eq!(content["games"].as_u64(), Some(101));
        drop(h);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A reader follows the generations its writer publishes (the
    /// read-only server beside the writer).
    #[test]
    fn a_reader_follows_the_writer() {
        let dir = std::env::temp_dir().join(format!("gpv-host-follow-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.to_str().unwrap_or_default().to_string();
        create(&path).unwrap_or_else(|e| panic!("{}", e.message));
        let w = Handle::open(&path, true).unwrap_or_else(|e| panic!("{}", e.message));
        let r = Handle::open(&path, false).unwrap_or_else(|e| panic!("{}", e.message));
        let g0 = r.generation().unwrap_or_else(|e| panic!("{}", e.message));
        assert_eq!(r.refresh().ok(), Some(g0), "nothing new: same generation");
        w.import(
            b"[White \"A\"]\n[Black \"B\"]\n[Result \"1-0\"]\n\n1. e4 1-0\n",
            None,
        )
        .unwrap_or_else(|e| panic!("{}", e.message));
        let g1 = w.generation().unwrap_or_else(|e| panic!("{}", e.message));
        assert!(g1 > g0);
        assert_eq!(
            r.generation().ok(),
            Some(g0),
            "a reader keeps its view until it follows"
        );
        assert_eq!(r.refresh().ok(), Some(g1));
        let content = r.content().unwrap_or_else(|e| panic!("{}", e.message));
        assert_eq!(content["games"].as_u64(), Some(1));
        assert_eq!(w.refresh().ok(), Some(g1), "a writer has nothing to follow");
        drop((r, w));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
