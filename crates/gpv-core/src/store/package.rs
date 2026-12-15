//! Portable packages and signed deltas (slice S2.6b: PKG01, PKG02, AT48).
//!
//! A **package** is a single file holding one generation of a base: its
//! manifest, its segments and, optionally, its sources, with an inventory
//! of SHA-256 fingerprints. It opens in place, read-only, without import
//! ([`Base::open`] on the file). A **delta** has the same structure; it
//! holds the files that generation M adds to generation N, M's manifest,
//! and N's identity (generation and manifest fingerprint). It is always
//! signed (Ed25519), and is applied atomically, following the publication
//! protocol (T02), to a base exactly at N.
//!
//! Layout (FORMAT.md §5.5): `GPVPACK1`, `u64` LE header length, the header
//! (JSON), then the files back to back; offsets count from the end of the
//! header.

use std::collections::{BTreeSet, HashMap};
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::backup::staging;
use super::{Base, StoreError, hex, manifest_name, publish_file, set_aside, sync_dir, unhex};

/// First bytes of a package or delta file.
pub const MAGIC: &[u8; 8] = b"GPVPACK1";
const FORMAT: &str = "gp-v-package";
const VERSION: u32 = 1;
/// Largest header accepted (the inventory of a large base fits easily).
const MAX_HEADER: u64 = 256 << 20;
/// Signature algorithm (RFC 8032, strict verification).
pub const ALGORITHM: &str = "ed25519";

/// One file of a package.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackedFile {
    /// Path in the base (`segments/…`, `sources/…`, `manifests/…`).
    pub path: String,
    /// Offset from the end of the header.
    pub offset: u64,
    /// Length.
    pub bytes: u64,
    /// SHA-256 (hex).
    pub sha256: String,
}

/// Generation a delta applies to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeltaBase {
    /// Generation N.
    pub generation: u64,
    /// SHA-256 (hex) of N's manifest file.
    pub manifest_sha256: String,
    /// Purges N holds.
    pub purges: usize,
}

/// Rights of one source, as declared at import (never deduced).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourceRights {
    /// Source identifier.
    pub id: u64,
    /// SHA-256 (hex) of its bytes.
    pub sha256: String,
    /// Origin.
    pub origin: String,
    /// Rights or licence mention, if declared.
    pub rights: Option<String>,
    /// Bytes included in the package.
    pub included: bool,
}

/// Signature of a header.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageSignature {
    /// Algorithm: [`ALGORITHM`].
    pub algorithm: String,
    /// Public key (32 bytes, hex).
    pub public_key: String,
    /// Signature (64 bytes, hex) of the header serialised without this
    /// field.
    pub value: String,
}

/// Header of a package or delta.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageHeader {
    /// `gp-v-package`.
    pub format: String,
    /// Version of the package layout.
    pub version: u32,
    /// Base format version.
    pub base_format: [u16; 2],
    /// Database identifier (hex).
    pub database: String,
    /// Generation held (M for a delta).
    pub generation: u64,
    /// Path of the manifest file.
    pub manifest: String,
    /// SHA-256 (hex) of the manifest file.
    pub manifest_sha256: String,
    /// For a delta: the generation it applies to.
    pub from: Option<DeltaBase>,
    /// Sources included.
    pub sources_included: bool,
    /// Global notice declared by the publisher.
    pub notice: Option<String>,
    /// Rights of each source.
    pub rights: Vec<SourceRights>,
    /// Purges the generation holds (FIN25).
    pub purges: usize,
    /// Files.
    pub files: Vec<PackedFile>,
    /// Signature (always present on a delta).
    pub signature: Option<PackageSignature>,
}

/// Options of a package or delta.
#[derive(Clone, Debug, Default)]
pub struct PackOptions {
    /// Include the sources (the games' exact bytes, DQ06).
    pub sources: bool,
    /// Global notice declared by the publisher.
    pub notice: Option<String>,
    /// Ed25519 secret key (32-byte seed); required for a delta.
    pub key: Option<[u8; 32]>,
}

/// Outcome of writing a package or delta.
#[derive(Clone, Debug, Serialize)]
pub struct PackReport {
    /// Generation held.
    pub generation: u64,
    /// Files written.
    pub files: usize,
    /// Size of the package file.
    pub bytes: u64,
    /// Signed.
    pub signed: bool,
}

/// Outcome of applying a delta.
#[derive(Clone, Debug, Serialize)]
pub struct ApplyReport {
    /// Generation before.
    pub from: u64,
    /// Generation after.
    pub to: u64,
    /// Files written.
    pub files_written: usize,
    /// Bytes written.
    pub bytes_written: u64,
    /// Purges the delta brought (their data was collected).
    pub purges_applied: usize,
    /// Files removed by that collection.
    pub files_collected: usize,
}

/// Public key of a secret key (both 32 bytes).
#[must_use]
pub fn public_key(secret: &[u8; 32]) -> [u8; 32] {
    SigningKey::from_bytes(secret).verifying_key().to_bytes()
}

fn bad(m: impl Into<String>) -> StoreError {
    StoreError::Invalid(m.into())
}

fn json_err(e: &serde_json::Error) -> StoreError {
    StoreError::corrupt(format!("package header: {e}"))
}

/// Bytes the signature covers.
fn signed_bytes(h: &PackageHeader) -> Result<Vec<u8>, StoreError> {
    let mut c = h.clone();
    c.signature = None;
    serde_json::to_vec(&c).map_err(|e| json_err(&e))
}

fn sign(h: &mut PackageHeader, secret: &[u8; 32]) -> Result<(), StoreError> {
    let key = SigningKey::from_bytes(secret);
    let sig = key.sign(&signed_bytes(h)?);
    h.signature = Some(PackageSignature {
        algorithm: ALGORITHM.into(),
        public_key: hex(&key.verifying_key().to_bytes()),
        value: hex(&sig.to_bytes()),
    });
    Ok(())
}

/// Checks the signature of `h` against `trusted`.
fn check_signature(h: &PackageHeader, trusted: &[u8; 32]) -> Result<(), StoreError> {
    let s = h
        .signature
        .as_ref()
        .ok_or_else(|| bad("package not signed"))?;
    if s.algorithm != ALGORITHM {
        return Err(bad(format!("signature algorithm {}", s.algorithm)));
    }
    if unhex::<32>(&s.public_key) != Some(*trusted) {
        return Err(bad("signed by another key"));
    }
    let key = VerifyingKey::from_bytes(trusted).map_err(|_| bad("invalid public key"))?;
    let value = unhex::<64>(&s.value).ok_or_else(|| bad("invalid signature encoding"))?;
    key.verify_strict(&signed_bytes(h)?, &Signature::from_bytes(&value))
        .map_err(|_| bad("signature does not verify"))
}

fn file_sha(path: &Path) -> Result<([u8; 32], u64), StoreError> {
    let mut f = File::open(path)?;
    let mut h = Sha256::new();
    let n = io::copy(&mut f, &mut h)?;
    Ok((h.finalize().into(), n))
}

/// A package file opened for reading.
#[derive(Debug)]
pub(crate) struct Packed {
    path: PathBuf,
    header: PackageHeader,
    index: HashMap<String, (u64, u64)>,
}

/// Whether a package may hold `path`: `manifests/MANIFEST-…`,
/// `segments/<name>` or `sources/<sha256 in hex>`, one component under
/// its directory. Anything else (absolute path, drive prefix, `..`,
/// nested directory) is refused before a byte is read or written: an
/// unsigned package is untrusted input (GEN-02).
pub(crate) fn managed_path(path: &str) -> bool {
    let one = |n: &str| !n.is_empty() && n != "." && n != ".." && !n.contains(['/', '\\', ':']);
    path.strip_prefix("segments/").is_some_and(one)
        || path
            .strip_prefix("manifests/")
            .is_some_and(|n| one(n) && n.starts_with("MANIFEST-"))
        || path
            .strip_prefix("sources/")
            .is_some_and(|n| unhex::<32>(n).is_some())
}

impl Packed {
    /// Reads and checks the header.
    pub(crate) fn open(path: &Path) -> Result<Self, StoreError> {
        let mut f = File::open(path)?;
        let total = f.metadata()?.len();
        let mut head = [0_u8; 16];
        f.read_exact(&mut head)
            .map_err(|_| StoreError::corrupt("not a GP-V package"))?;
        if head.get(..8) != Some(&MAGIC[..]) {
            return Err(StoreError::corrupt("not a GP-V package"));
        }
        let mut len = [0_u8; 8];
        len.copy_from_slice(head.get(8..).unwrap_or(&[0; 8]));
        let len = u64::from_le_bytes(len);
        if len > MAX_HEADER || len.saturating_add(16) > total {
            return Err(StoreError::corrupt("package header length"));
        }
        let mut raw = vec![0_u8; usize::try_from(len).map_err(|_| bad("header"))?];
        f.read_exact(&mut raw)?;
        let header: PackageHeader = serde_json::from_slice(&raw).map_err(|e| json_err(&e))?;
        if header.format != FORMAT || header.version != VERSION {
            return Err(StoreError::Version(format!(
                "package {} {}",
                header.format, header.version
            )));
        }
        if !header.manifest.starts_with("manifests/") || !managed_path(&header.manifest) {
            return Err(StoreError::corrupt(format!(
                "package manifest {}",
                header.manifest
            )));
        }
        let data = 16_u64.saturating_add(len);
        let mut index = HashMap::new();
        for file in &header.files {
            let start = data.saturating_add(file.offset);
            if !managed_path(&file.path)
                || start.checked_add(file.bytes).is_none_or(|e| e > total)
                || index
                    .insert(file.path.clone(), (start, file.bytes))
                    .is_some()
            {
                return Err(StoreError::corrupt(format!("package entry {}", file.path)));
            }
        }
        Ok(Self {
            path: path.to_path_buf(),
            header,
            index,
        })
    }

    pub(crate) const fn header(&self) -> &PackageHeader {
        &self.header
    }

    /// Absolute offset and length of a file.
    pub(crate) fn range(&self, path: &str) -> Option<(u64, u64)> {
        self.index.get(path).copied()
    }

    /// Reader over a file of the package.
    pub(crate) fn reader(&self, path: &str) -> Result<Box<dyn BufRead>, StoreError> {
        let (start, len) = self
            .range(path)
            .ok_or_else(|| bad(format!("{path}: not in this package (sources excluded?)")))?;
        let mut f = File::open(&self.path)?;
        f.seek(SeekFrom::Start(start))?;
        Ok(Box::new(BufReader::new(f.take(len))))
    }

    fn bytes(&self, path: &str) -> Result<Vec<u8>, StoreError> {
        let mut out = Vec::new();
        self.reader(path)?.read_to_end(&mut out)?;
        Ok(out)
    }

    /// Every file against its fingerprint; the problems found.
    pub(crate) fn verify(&self) -> Result<Vec<String>, StoreError> {
        let mut problems = Vec::new();
        for file in &self.header.files {
            let mut h = Sha256::new();
            io::copy(&mut self.reader(&file.path)?, &mut h)?;
            if hex(&h.finalize()) != file.sha256 {
                problems.push(format!("{}: SHA-256 differs from the inventory", file.path));
            }
        }
        Ok(problems)
    }

    /// The manifest file, checked against the header.
    fn manifest(&self) -> Result<(String, Vec<u8>), StoreError> {
        let raw = self.bytes(&self.header.manifest)?;
        if hex(&Sha256::digest(&raw)) != self.header.manifest_sha256 {
            return Err(StoreError::corrupt("package manifest fingerprint"));
        }
        let name = self
            .header
            .manifest
            .strip_prefix("manifests/")
            .ok_or_else(|| StoreError::corrupt("package manifest path"))?;
        Ok((name.to_string(), raw))
    }
}

/// Files of a package, in order, with their origin on disk.
struct Plan {
    header: PackageHeader,
    sources: Vec<PathBuf>,
}

impl Base {
    /// Opens a portable package in place, read-only (PKG01).
    ///
    /// # Errors
    /// Not a package, a delta, corrupted header or manifest, I/O.
    pub fn open_package(path: &Path) -> Result<Self, StoreError> {
        let p = Packed::open(path)?;
        if p.header.from.is_some() {
            return Err(bad(
                "a delta is not a base: apply it to a base at its generation",
            ));
        }
        let (name, raw) = p.manifest()?;
        let manifest = Self::parse_manifest(&raw, &name)?;
        if manifest.database != p.header.database || manifest.generation != p.header.generation {
            return Err(StoreError::corrupt("package header and manifest differ"));
        }
        Self::assemble(path, manifest, Some(p))
    }

    /// Header of the package this base was opened from.
    #[must_use]
    pub fn package_header(&self) -> Option<&PackageHeader> {
        self.package.as_ref().map(Packed::header)
    }

    /// Bytes of the current manifest file.
    fn manifest_bytes(&self) -> Result<Vec<u8>, StoreError> {
        Ok(fs::read(
            self.root
                .join("manifests")
                .join(manifest_name(self.manifest.generation)),
        )?)
    }

    /// Files of the current generation (manifest, segments, sources if
    /// asked), minus those `skip` already holds (path and fingerprint).
    fn pack_plan(
        &self,
        options: &PackOptions,
        from: Option<DeltaBase>,
        skip: &HashMap<String, String>,
    ) -> Result<Plan, StoreError> {
        if self.package.is_some() {
            return Err(bad("write packages from a base directory"));
        }
        let manifest = format!("manifests/{}", manifest_name(self.manifest.generation));
        let mut paths: Vec<String> = self
            .manifest
            .segments
            .iter()
            .map(|s| s.file.clone())
            .collect();
        let mut rights = Vec::new();
        let mut shas = BTreeSet::new();
        for s in self.sources.values() {
            rights.push(SourceRights {
                id: s.id.0,
                sha256: hex(&s.sha256),
                origin: s.meta.origin.clone(),
                rights: s.meta.rights.clone(),
                included: options.sources,
            });
            if options.sources {
                shas.insert(s.sha256);
                shas.extend(s.meta.derived_from.iter().map(|(_, sha)| *sha));
            }
        }
        paths.extend(shas.iter().map(|sha| format!("sources/{}", hex(sha))));
        paths.push(manifest.clone());
        let mut files = Vec::new();
        let mut offset = 0_u64;
        let mut manifest_sha256 = String::new();
        for path in paths {
            let (sha, bytes) = file_sha(&self.root.join(&path))?;
            let sha = hex(&sha);
            if path == manifest {
                manifest_sha256.clone_from(&sha);
            } else if skip.get(&path) == Some(&sha) {
                continue;
            }
            files.push(PackedFile {
                path,
                offset,
                bytes,
                sha256: sha,
            });
            offset = offset.saturating_add(bytes);
        }
        let header = PackageHeader {
            format: FORMAT.into(),
            version: VERSION,
            base_format: self.manifest.format_version,
            database: self.manifest.database.clone(),
            generation: self.manifest.generation,
            manifest,
            manifest_sha256,
            from,
            sources_included: options.sources,
            notice: options.notice.clone(),
            rights,
            purges: self.manifest.purges.len(),
            files,
            signature: None,
        };
        let sources = header
            .files
            .iter()
            .map(|f| self.root.join(&f.path))
            .collect();
        Ok(Plan { header, sources })
    }

    /// Writes `plan` to `dest` (which must not exist): a temporary file,
    /// synced, then renamed.
    fn write_pack(
        plan: Plan,
        dest: &Path,
        key: Option<&[u8; 32]>,
    ) -> Result<PackReport, StoreError> {
        if dest.exists() {
            return Err(bad(format!("{} already exists", dest.display())));
        }
        let mut header = plan.header;
        if let Some(k) = key {
            sign(&mut header, k)?;
        }
        let raw = serde_json::to_vec(&header).map_err(|e| json_err(&e))?;
        // A staging name of its own, never an existing file: nothing
        // beside `dest` is truncated.
        let tmp = staging(dest);
        let mut out = io::BufWriter::new(File::create_new(&tmp).map_err(|e| {
            StoreError::Io(io::Error::new(
                e.kind(),
                format!(
                    "{}: {e} (left by an interrupted run? remove it)",
                    tmp.display()
                ),
            ))
        })?);
        let written = (|| -> Result<u64, StoreError> {
            out.write_all(MAGIC)?;
            out.write_all(&(raw.len() as u64).to_le_bytes())?;
            out.write_all(&raw)?;
            for (file, path) in header.files.iter().zip(&plan.sources) {
                let mut h = Sha256::new();
                let mut input = File::open(path)?;
                let mut buf = vec![0_u8; 1 << 20];
                loop {
                    let n = input.read(&mut buf)?;
                    if n == 0 {
                        break;
                    }
                    let chunk = buf.get(..n).unwrap_or_default();
                    h.update(chunk);
                    out.write_all(chunk)?;
                }
                if hex(&h.finalize()) != file.sha256 {
                    return Err(bad(format!("{}: changed while packaging", file.path)));
                }
            }
            let f = out
                .into_inner()
                .map_err(|e| StoreError::Io(e.into_error()))?;
            f.sync_all()?;
            let bytes = f.metadata()?.len();
            drop(f);
            fs::rename(&tmp, dest)?;
            Ok(bytes)
        })();
        let bytes = match written {
            Ok(b) => b,
            Err(e) => {
                // Ours (created above): removing it touches nothing else.
                let _ = fs::remove_file(&tmp);
                return Err(e);
            }
        };
        if let Some(dir) = dest.parent().filter(|d| !d.as_os_str().is_empty()) {
            sync_dir(dir)?;
        }
        Ok(PackReport {
            generation: header.generation,
            files: header.files.len(),
            bytes,
            signed: header.signature.is_some(),
        })
    }

    /// Writes the current generation as a portable package (PKG01).
    ///
    /// # Errors
    /// Destination exists, package opened, I/O.
    pub fn package(&self, dest: &Path, options: &PackOptions) -> Result<PackReport, StoreError> {
        let plan = self.pack_plan(options, None, &HashMap::new())?;
        Self::write_pack(plan, dest, options.key.as_ref())
    }

    /// Writes the delta from the generation held by the package `from`
    /// (N) to the current one (M), signed (PKG02).
    ///
    /// # Errors
    /// No key, `from` of another base or not older, options that differ
    /// from `from`'s, I/O.
    pub fn delta(
        &self,
        from: &Path,
        dest: &Path,
        options: &PackOptions,
    ) -> Result<PackReport, StoreError> {
        let key = options
            .key
            .ok_or_else(|| bad("a delta must be signed: give a key"))?;
        let n = Packed::open(from)?;
        let h = n.header();
        if h.database != self.manifest.database {
            return Err(bad("the package comes from another base"));
        }
        if h.generation >= self.manifest.generation {
            return Err(bad(format!(
                "the package holds generation {}, not older than {}",
                h.generation, self.manifest.generation
            )));
        }
        if h.sources_included != options.sources {
            return Err(bad("sources included or not, as in the package"));
        }
        let skip: HashMap<String, String> = h
            .files
            .iter()
            .map(|f| (f.path.clone(), f.sha256.clone()))
            .collect();
        let base = DeltaBase {
            generation: h.generation,
            manifest_sha256: h.manifest_sha256.clone(),
            purges: h.purges,
        };
        let plan = self.pack_plan(options, Some(base), &skip)?;
        Self::write_pack(plan, dest, Some(&key))
    }

    /// Applies a delta (PKG02): refused, without any write, unless it is
    /// signed by `trusted`, every file matches its fingerprint and this
    /// base is exactly at its generation N. Files first, then the
    /// manifest, then `CURRENT` (T02). Purges it brings are enforced by
    /// collecting every file the new generation no longer references.
    ///
    /// # Errors
    /// The refusals above (`Conflict` for a base not at N), read-only
    /// base, pending batch, I/O.
    pub fn apply_delta(
        &mut self,
        delta: &Path,
        trusted: &[u8; 32],
    ) -> Result<ApplyReport, StoreError> {
        self.writer()?;
        if !self.batch.is_empty() {
            return Err(bad("publish the pending batch before applying a delta"));
        }
        let d = Packed::open(delta)?;
        let h = d.header().clone();
        let from = h.from.clone().ok_or_else(|| bad("not a delta"))?;
        check_signature(&h, trusted)?;
        if h.database != self.manifest.database {
            return Err(StoreError::Conflict("the delta is for another base".into()));
        }
        let mine = hex(&Sha256::digest(self.manifest_bytes()?));
        if from.generation != self.manifest.generation || from.manifest_sha256 != mine {
            return Err(StoreError::Conflict(format!(
                "the delta applies to generation {} ({}), this base is at {} ({})",
                from.generation,
                from.manifest_sha256.get(..12).unwrap_or_default(),
                self.manifest.generation,
                mine.get(..12).unwrap_or_default()
            )));
        }
        let problems = d.verify()?;
        if !problems.is_empty() {
            return Err(StoreError::corrupt(problems.join("; ")));
        }
        let (name, raw) = d.manifest()?;
        let next = Self::parse_manifest(&raw, &name)?;
        if next.database != self.manifest.database
            || next.generation != h.generation
            || next.generation <= self.manifest.generation
        {
            return Err(StoreError::corrupt("delta manifest"));
        }
        // Every segment of M is here or in the delta.
        for s in &next.segments {
            let here = self
                .manifest
                .segments
                .iter()
                .any(|m| m.file == s.file && m.xxh3 == s.xxh3);
            if !here && d.range(&s.file).is_none() {
                return Err(StoreError::corrupt(format!(
                    "{}: missing from the delta",
                    s.file
                )));
            }
        }
        for f in &h.files {
            let ok = f.path == h.manifest
                || f.path
                    .strip_prefix("segments/")
                    .is_some_and(|n| !n.contains(['/', '\\']))
                || f.path
                    .strip_prefix("sources/")
                    .is_some_and(|n| unhex::<32>(n).is_some());
            if !ok {
                return Err(StoreError::corrupt(format!("{}: unexpected path", f.path)));
            }
        }

        // Writes: files, synced, then the manifest, then CURRENT.
        let mut written = 0_usize;
        let mut bytes = 0_u64;
        for (i, f) in h.files.iter().enumerate() {
            if f.path == h.manifest {
                continue;
            }
            let target = self.root.join(&f.path);
            if f.path.starts_with("sources/") && target.exists() {
                continue; // content-addressed: already these bytes
            }
            let tmp = self.root.join("tmp").join(format!("delta.{i}"));
            let mut out = File::create(&tmp)?;
            io::copy(&mut d.reader(&f.path)?, &mut out)?;
            out.sync_all()?;
            drop(out);
            // Never over a file of another generation (review ROB-R6).
            set_aside(&self.root, &f.path)?;
            fs::rename(&tmp, &target)?;
            written = written.saturating_add(1);
            bytes = bytes.saturating_add(f.bytes);
        }
        sync_dir(&self.root.join("segments"))?;
        sync_dir(&self.root.join("sources"))?;
        set_aside(&self.root, &format!("manifests/{name}"))?;
        publish_file(&self.root, &self.root.join("manifests").join(&name), &raw)?;
        publish_file(
            &self.root,
            &self.root.join("CURRENT"),
            format!("{name}\n").as_bytes(),
        )?;

        let lock = self.lock.take();
        let mut reopened = Self::open(&self.root)?;
        reopened.lock = lock;
        reopened.reserve = self.reserve;
        reopened.head_limit = self.head_limit;
        *self = reopened;
        let purges = self.manifest.purges.len().saturating_sub(from.purges);
        let collected = if purges > 0 {
            self.collect(1, true)?.files.len()
        } else {
            0
        };
        Ok(ApplyReport {
            from: from.generation,
            to: self.manifest.generation,
            files_written: written,
            bytes_written: bytes,
            purges_applied: purges,
            files_collected: collected,
        })
    }

    /// Writes a full package out as a base directory, `dest` not existing
    /// (to receive deltas). Every file is checked against its
    /// fingerprint.
    ///
    /// # Errors
    /// Destination exists, a delta, damaged package, I/O.
    pub fn unpack(package: &Path, dest: &Path) -> Result<(), StoreError> {
        if dest.exists() {
            return Err(bad(format!("{} already exists", dest.display())));
        }
        let p = Packed::open(package)?;
        if p.header().from.is_some() {
            return Err(bad("a delta is applied, not unpacked"));
        }
        let problems = p.verify()?;
        if !problems.is_empty() {
            return Err(StoreError::corrupt(problems.join("; ")));
        }
        // A staging directory of its own: created here (never an existing
        // one, never removed if it was there), removed on failure.
        let tmp = staging(dest);
        fs::create_dir(&tmp).map_err(|e| {
            StoreError::Io(io::Error::new(
                e.kind(),
                format!(
                    "{}: {e} (left by an interrupted run? remove it)",
                    tmp.display()
                ),
            ))
        })?;
        let written = (|| -> Result<(), StoreError> {
            for d in ["segments", "sources", "manifests", "tmp"] {
                fs::create_dir(tmp.join(d))?;
            }
            for f in &p.header().files {
                // Paths were checked by `Packed::open` (`managed_path`).
                let mut out = File::create_new(tmp.join(&f.path))?;
                io::copy(&mut p.reader(&f.path)?, &mut out)?;
                out.sync_all()?;
            }
            let (name, _) = p.manifest()?;
            let mut c = File::create_new(tmp.join("CURRENT"))?;
            c.write_all(format!("{name}\n").as_bytes())?;
            c.sync_all()?;
            // Closed before the rename: Windows refuses to rename a
            // directory that holds an open file.
            drop(c);
            for d in ["segments", "sources", "manifests"] {
                sync_dir(&tmp.join(d))?;
            }
            sync_dir(&tmp)?;
            // Checked before it takes its name.
            Self::open(&tmp)?;
            fs::rename(&tmp, dest)?;
            if let Some(dir) = dest.parent().filter(|d| !d.as_os_str().is_empty()) {
                sync_dir(dir)?;
            }
            Ok(())
        })();
        if written.is_err() {
            // Ours (created above): removing it touches nothing else.
            let _ = fs::remove_dir_all(&tmp);
        }
        written
    }
}
