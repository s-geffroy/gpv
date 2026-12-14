//! Backup and verified restoration of a base (slice S2.4: T06, FIN11).
//!
//! A backup is a copy of one generation (its snapshot) with everything it
//! depends on: its manifest, its segments, the sources they declare
//! (derivations included). An inventory, written last, gives the size and
//! checksum of every file and the expected answers to a deterministic
//! sample of queries. It goes to a new directory, outside the base.
//!
//! A restoration copies a backup into a new directory, checks every
//! file against the inventory, opens and fully verifies the base, then
//! compares its answers with the inventory; only then is the directory
//! activated (renamed to its final name). Anything wrong: the directory
//! is not created.

// Derogation (DQ01 applies to the model): sizes and counters below are
// bounded by the files being copied.
#![allow(clippy::arithmetic_side_effects)]

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::{
    Base, BaseStats, StoreError, available_bytes, hex, manifest_name, read_inventory_file,
    sync_dir, unhex,
};
use crate::position::PositionKey;

/// Name of the inventory file of a backup.
pub const INVENTORY: &str = "BACKUP.json";
const INVENTORY_FORMAT: &str = "gp-v-backup";
const INVENTORY_VERSION: u32 = 1;
/// Positions and versions sampled for the result check.
const SAMPLE: u64 = 1000;

/// A file of a backup.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InventoryFile {
    /// Path relative to the backup (and to the restored base).
    pub path: String,
    /// Bytes.
    pub bytes: u64,
    /// SHA-256, hex.
    pub sha256: String,
}

/// Expected answers of the backed-up generation: counts, and a digest of
/// the occurrences of sampled positions and of the exact bytes of sampled
/// versions.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResultCheck {
    /// Counts of the base.
    pub stats: BaseStats,
    /// Positions sampled.
    pub positions: u64,
    /// Versions sampled.
    pub versions: u64,
    /// SHA-256 over the sampled answers, hex.
    pub digest: String,
}

/// Inventory of a backup (`BACKUP.json`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Inventory {
    /// `gp-v-backup`.
    pub format: String,
    /// Version of the inventory format.
    pub version: u32,
    /// Database identifier, hex.
    pub database: String,
    /// Generation backed up.
    pub generation: u64,
    /// Seconds since the Unix epoch when the backup was made.
    pub created: u64,
    /// Every file of the backup, `CURRENT` and the manifest included.
    pub files: Vec<InventoryFile>,
    /// Expected answers.
    pub results: ResultCheck,
}

/// What a restoration checked.
#[derive(Clone, Debug, Serialize)]
pub struct Restored {
    /// Directory of the restored base.
    pub root: PathBuf,
    /// Generation restored.
    pub generation: u64,
    /// Files copied and checked.
    pub files: usize,
    /// Bytes copied.
    pub bytes: u64,
    /// The answers that were compared.
    pub results: ResultCheck,
}

/// Copies `input` into a new file `path`, synced; returns its size and
/// SHA-256.
fn copy_file(input: &mut dyn Read, path: &Path) -> Result<(u64, [u8; 32]), StoreError> {
    let mut out = File::create_new(path)?;
    let mut h = Sha256::new();
    let mut buf = vec![0_u8; 8 << 20];
    let mut total = 0_u64;
    loop {
        let n = input.read(&mut buf)?;
        if n == 0 {
            break;
        }
        let chunk = buf.get(..n).unwrap_or_default();
        h.update(chunk);
        out.write_all(chunk)?;
        total += n as u64;
    }
    out.sync_all()?;
    Ok((total, h.finalize().into()))
}

/// A writer that hashes what goes through it (segments, copied by
/// [`super::segment::Segment::copy_to`]).
struct Hashing {
    out: File,
    sha: Sha256,
    bytes: u64,
}

impl Write for Hashing {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.out.write(buf)?;
        self.sha.update(buf.get(..n).unwrap_or_default());
        self.bytes += n as u64;
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.out.flush()
    }
}

/// Refuses a destination that exists, or that lies inside `base`.
fn check_destination(dest: &Path, base: Option<&Path>) -> Result<PathBuf, StoreError> {
    if dest.exists() {
        return Err(StoreError::Invalid(format!(
            "{} already exists",
            dest.display()
        )));
    }
    let name = dest
        .file_name()
        .ok_or_else(|| StoreError::Invalid("destination has no name".into()))?;
    let parent = match dest.parent() {
        Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
        _ => PathBuf::from("."),
    };
    let parent = parent.canonicalize()?;
    if let Some(base) = base {
        let base = base.canonicalize()?;
        if parent.starts_with(&base) {
            return Err(StoreError::Invalid(
                "the destination must be outside the base".into(),
            ));
        }
    }
    Ok(parent.join(name))
}

/// A staging directory next to `dest`, renamed to `dest` when complete.
pub(super) fn staging(dest: &Path) -> PathBuf {
    let name = dest
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    dest.with_file_name(format!(".{name}.partial-{}", std::process::id()))
}

/// Creates the staging directory, which must not exist: in a container the
/// process number is the same at each start, so an interrupted copy under
/// the same name would otherwise mix its files with the new ones (review
/// 2026-12-10, DATA-6).
fn create_stage(stage: &Path) -> Result<(), StoreError> {
    fs::create_dir(stage).map_err(|e| {
        if e.kind() == io::ErrorKind::AlreadyExists {
            let name = stage.file_name().unwrap_or_default().to_string_lossy();
            StoreError::Invalid(format!(
                "{name} exists: copy in progress, or left by an interrupted one (then remove it)"
            ))
        } else {
            e.into()
        }
    })
}

fn activate(stage: &Path, dest: &Path) -> Result<(), StoreError> {
    sync_dir(stage)?;
    fs::rename(stage, dest)?;
    if let Some(parent) = dest.parent() {
        sync_dir(parent)?;
    }
    Ok(())
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

impl Base {
    /// Expected answers of this generation, from a deterministic sample
    /// (positions spread over the position index, versions spread over
    /// the identifiers; their occurrences and exact bytes).
    ///
    /// # Errors
    /// Corruption, I/O.
    pub fn result_check(&self) -> Result<ResultCheck, StoreError> {
        let stats = self.stats()?;
        let mut h = Sha256::new();
        // Positions: every `step`-th key of every segment, in manifest
        // order, then their occurrences in the whole generation.
        let keys_total: u64 = self
            .segments
            .iter()
            .filter_map(|s| s.table("positions").map(super::segment::Table::len))
            .sum();
        let step = (keys_total / SAMPLE).max(1);
        let mut positions = 0_u64;
        for seg in &self.segments {
            let Some(mut c) = seg.cursor("positions") else {
                continue;
            };
            let mut i = 0_u64;
            while let Some((k, _)) = c.next_entry()? {
                if i.is_multiple_of(step) {
                    let key = PositionKey::from_bytes(&k)
                        .map_err(|e| StoreError::corrupt(e.to_string()))?;
                    h.update(&k);
                    for o in self.occurrences(&key)? {
                        h.update(o.version.0.to_le_bytes());
                        h.update(o.ply.to_le_bytes());
                    }
                    positions += 1;
                }
                i += 1;
            }
        }
        // Versions: exact bytes and identities.
        let ids = self.version_ids()?;
        let vstep = (ids.len() as u64 / SAMPLE).max(1);
        let mut versions = 0_u64;
        for id in ids.iter().step_by(usize::try_from(vstep).unwrap_or(1)) {
            let v = self
                .version(*id)?
                .ok_or_else(|| StoreError::corrupt("listed version missing"))?;
            h.update(format!("{:?}|{:?}|{:?}", v.id, v.game, v.trajectory).as_bytes());
            h.update(self.version_bytes(&v)?);
            versions += 1;
        }
        let d: [u8; 32] = h.finalize().into();
        Ok(ResultCheck {
            stats,
            positions,
            versions,
            digest: hex(&d),
        })
    }

    /// Backs up this generation into `dest`, a new directory outside the
    /// base (T06). Files are read through handles opened before copying,
    /// so a publication or a collection meanwhile does not change what is
    /// copied; each segment is checked against its manifest checksum and
    /// each source against its SHA-256 while copied: damage is reported,
    /// never backed up. The directory appears under its name only when
    /// complete.
    ///
    /// # Errors
    /// Destination exists or lies inside the base, disk space, damage,
    /// I/O.
    pub fn backup(&self, dest: &Path) -> Result<Inventory, StoreError> {
        let dest = check_destination(dest, Some(&self.root))?;
        // Every source this generation declares, opened now.
        let mut shas = std::collections::BTreeSet::new();
        for s in self.sources.values() {
            shas.insert(s.sha256);
            for (_, sha) in &s.meta.derived_from {
                shas.insert(*sha);
            }
        }
        // Sizes now; each source is opened when copied (a base holds
        // thousands of them: never all open at once). Sources leave a base
        // only by a purge, so the snapshot still finds them.
        let mut sources = Vec::new();
        for sha in &shas {
            let len = fs::metadata(self.source_path(sha))?.len();
            sources.push((*sha, len));
        }
        let manifest_file = manifest_name(self.manifest.generation);
        // The manifest as this snapshot read it (its file may have been
        // collected since).
        let manifest_bytes = serde_json::to_vec_pretty(&self.manifest)
            .map_err(|e| StoreError::Invalid(format!("manifest: {e}")))?;
        let needed: u64 = self.manifest.segments.iter().map(|s| s.bytes).sum::<u64>()
            + sources.iter().map(|s| s.1).sum::<u64>()
            + manifest_bytes.len() as u64;
        let parent = dest.parent().unwrap_or(Path::new("."));
        if let Some(available) = available_bytes(parent)
            && available < needed.saturating_add(self.reserve)
        {
            return Err(StoreError::DiskFull {
                needed: needed.saturating_add(self.reserve),
                available,
            });
        }

        let stage = staging(&dest);
        create_stage(&stage)?;
        let result = (|| -> Result<Inventory, StoreError> {
            for d in ["manifests", "segments", "sources", "tmp"] {
                fs::create_dir(stage.join(d))?;
            }
            let mut files = Vec::new();
            let mut add = |path: String, bytes: u64, sha: [u8; 32]| {
                files.push(InventoryFile {
                    path,
                    bytes,
                    sha256: hex(&sha),
                });
            };
            for (s, seg) in self.manifest.segments.iter().zip(&self.segments) {
                let mut w = Hashing {
                    out: File::create_new(stage.join(&s.file))?,
                    sha: Sha256::new(),
                    bytes: 0,
                };
                let xxh3 = seg.copy_to(&mut w)?;
                if format!("{xxh3:016x}") != s.xxh3 || w.bytes != s.bytes {
                    return Err(StoreError::corrupt(format!(
                        "{}: differs from its manifest; not backed up",
                        s.file
                    )));
                }
                w.out.sync_all()?;
                add(s.file.clone(), w.bytes, w.sha.finalize().into());
            }
            for (sha, _) in sources {
                let mut f = File::open(self.source_path(&sha))?;
                let path = format!("sources/{}", hex(&sha));
                let (bytes, got) = copy_file(&mut f, &stage.join(&path))?;
                if got != sha {
                    return Err(StoreError::corrupt(format!(
                        "{path}: SHA-256 differs; not backed up"
                    )));
                }
                add(path, bytes, got);
            }
            let path = format!("manifests/{manifest_file}");
            let (bytes, sha) = copy_file(&mut &manifest_bytes[..], &stage.join(&path))?;
            add(path, bytes, sha);
            let current = format!("{manifest_file}\n");
            let (bytes, sha) = copy_file(&mut current.as_bytes(), &stage.join("CURRENT"))?;
            add("CURRENT".into(), bytes, sha);
            for d in ["manifests", "segments", "sources"] {
                sync_dir(&stage.join(d))?;
            }
            let inventory = Inventory {
                format: INVENTORY_FORMAT.into(),
                version: INVENTORY_VERSION,
                database: self.manifest.database.clone(),
                generation: self.manifest.generation,
                created: now(),
                files,
                results: self.result_check()?,
            };
            let json = serde_json::to_vec_pretty(&inventory)
                .map_err(|e| StoreError::Invalid(format!("inventory: {e}")))?;
            copy_file(&mut &json[..], &stage.join(INVENTORY))?;
            activate(&stage, &dest)?;
            Ok(inventory)
        })();
        if result.is_err() {
            let _ = fs::remove_dir_all(&stage);
        }
        result
    }

    /// Checks a backup in place: inventory readable, every file present
    /// with its size and SHA-256, no file the inventory does not list.
    /// Returns the problems found.
    ///
    /// # Errors
    /// Unreadable inventory, I/O on the backup directory.
    pub fn verify_backup(backup: &Path) -> Result<(Inventory, Vec<String>), StoreError> {
        let inventory = read_inventory(backup)?;
        let mut problems = Vec::new();
        let mut listed = std::collections::BTreeSet::new();
        for f in &inventory.files {
            listed.insert(f.path.clone());
            match File::open(backup.join(&f.path)) {
                Ok(mut file) => {
                    let mut h = Sha256::new();
                    let n = io::copy(&mut file, &mut h)?;
                    let sha: [u8; 32] = h.finalize().into();
                    if n != f.bytes || hex(&sha) != f.sha256 {
                        problems.push(format!("{}: differs from the inventory", f.path));
                    }
                }
                Err(e) => problems.push(format!("{}: {e}", f.path)),
            }
        }
        for d in ["manifests", "segments", "sources"] {
            for e in fs::read_dir(backup.join(d))? {
                let path = format!("{d}/{}", e?.file_name().to_string_lossy());
                if !listed.contains(&path) {
                    problems.push(format!("{path}: not in the inventory"));
                }
            }
        }
        Ok((inventory, problems))
    }

    /// Restores `backup` into `dest`, a new directory (T06): copies and
    /// checks every file against the inventory, opens the base, verifies
    /// it fully, compares its answers with the inventory, then activates
    /// it. On any failure `dest` is not created.
    ///
    /// # Errors
    /// Destination exists, damaged or incomplete backup, different
    /// answers, disk space, I/O.
    pub fn restore(backup: &Path, dest: &Path) -> Result<Restored, StoreError> {
        let dest = check_destination(dest, None)?;
        let inventory = read_inventory(backup)?;
        let needed: u64 = inventory.files.iter().map(|f| f.bytes).sum();
        let parent = dest.parent().unwrap_or(Path::new("."));
        if let Some(available) = available_bytes(parent)
            && available < needed.saturating_add(super::DEFAULT_DISK_RESERVE)
        {
            return Err(StoreError::DiskFull {
                needed: needed.saturating_add(super::DEFAULT_DISK_RESERVE),
                available,
            });
        }
        let stage = staging(&dest);
        create_stage(&stage)?;
        let result = (|| -> Result<Restored, StoreError> {
            for d in ["manifests", "segments", "sources", "tmp"] {
                fs::create_dir(stage.join(d))?;
            }
            let mut bytes = 0_u64;
            for f in &inventory.files {
                let safe = !f.path.contains("..")
                    && !f.path.starts_with('/')
                    && (f.path == "CURRENT"
                        || ["manifests/", "segments/", "sources/"]
                            .iter()
                            .any(|d| f.path.starts_with(d)));
                if !safe {
                    return Err(StoreError::corrupt(format!("inventory path {}", f.path)));
                }
                let mut input = File::open(backup.join(&f.path))?;
                let (n, sha) = copy_file(&mut input, &stage.join(&f.path))?;
                if n != f.bytes || hex(&sha) != f.sha256 {
                    return Err(StoreError::corrupt(format!(
                        "{}: differs from the inventory",
                        f.path
                    )));
                }
                bytes += n;
            }
            for d in ["manifests", "segments", "sources"] {
                sync_dir(&stage.join(d))?;
            }
            // Seek copies (K09) are derived from the sources, which the
            // inventory has just checked: rebuilt, not backed up (K19).
            // Without them, every record is read by decoding its source
            // from the start, the answer check below included.
            Self::open_writer(&stage)?.build_seek_copies()?;
            let base = Self::open(&stage)?;
            if base.generation() != inventory.generation
                || base.manifest.database != inventory.database
            {
                return Err(StoreError::corrupt(
                    "restored base differs from the inventory",
                ));
            }
            let problems = base.verify()?;
            if !problems.is_empty() {
                return Err(StoreError::corrupt(format!(
                    "restored base does not verify: {}",
                    problems.join("; ")
                )));
            }
            let results = base.result_check()?;
            if results != inventory.results {
                return Err(StoreError::corrupt(
                    "restored base gives other answers than the backed-up one",
                ));
            }
            drop(base);
            activate(&stage, &dest)?;
            Ok(Restored {
                root: dest.clone(),
                generation: inventory.generation,
                files: inventory.files.len(),
                bytes,
                results,
            })
        })();
        if result.is_err() {
            let _ = fs::remove_dir_all(&stage);
        }
        result
    }
}

fn read_inventory(backup: &Path) -> Result<Inventory, StoreError> {
    let raw = read_inventory_file(&backup.join(INVENTORY))?;
    let inventory: Inventory = serde_json::from_slice(&raw)
        .map_err(|e| StoreError::corrupt(format!("{INVENTORY}: {e}")))?;
    if inventory.format != INVENTORY_FORMAT || inventory.version != INVENTORY_VERSION {
        return Err(StoreError::Version(format!(
            "backup inventory {} {}",
            inventory.format, inventory.version
        )));
    }
    if unhex::<16>(&inventory.database).is_none() {
        return Err(StoreError::corrupt("inventory database identifier"));
    }
    Ok(inventory)
}
