//! Durable base (S2.1) against the in-memory catalogue of S1 (reference
//! model): same identifiers, same versions, same position index (G02).

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use gpv_core::catalog::{Catalog, ImportPolicy, SourceMeta};
use gpv_core::store::{Base, Occurrence, StoreError, StorePolicy};

const EDGE: &[u8] = include_bytes!("../../../tests/fixtures/scid/edge.pgn");
const FENSTD: &[u8] = include_bytes!("../../../tests/fixtures/scid/fenstd.pgn");
const FIXTURE: &[u8] = include_bytes!("../../../tests/oracle/gtp-0.2.0/fixture.pgn");
const PARTIAL: &[u8] = include_bytes!("../../../tests/oracle/gtp-0.2.0/partial.pgn");

/// Transpositions and an exact duplicate (shared trajectory).
const TRANSPOSE: &[u8] = b"[Event \"T1\"]\n[Result \"*\"]\n\n1. e4 e5 2. Nf3 Nc6 *\n\n\
[Event \"T2\"]\n[Result \"*\"]\n\n1. Nf3 Nc6 2. e4 e5 *\n\n\
[Event \"T3 duplicate of T1\"]\n[Result \"*\"]\n\n1. e4 e5 2. Nf3 Nc6 *\n\n\
[Event \"T4 repetition\"]\n[Result \"1/2-1/2\"]\n\n1. Nf3 Nf6 2. Ng1 Ng8 3. Nf3 Nf6 4. Ng1 Ng8 1/2-1/2\n";

/// One valid game, one illegal one: refused as a whole by a strict import.
const BAD: &[u8] =
    b"[Event \"ok\"]\n[Result \"*\"]\n\n1. d4 *\n\n[Event \"bad\"]\n[Result \"*\"]\n\n1. e5 *\n";

fn temp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("gpv-store-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    d
}

fn meta(origin: &str) -> SourceMeta {
    SourceMeta {
        origin: origin.into(),
        ..SourceMeta::default()
    }
}

fn zstd(bytes: &[u8]) -> Vec<u8> {
    ruzstd::encoding::compress_to_vec(bytes, ruzstd::encoding::CompressionLevel::Fastest)
}

fn corpus() -> Vec<(&'static str, Vec<u8>, bool)> {
    vec![
        ("edge.pgn", EDGE.to_vec(), false),
        ("fenstd.pgn", FENSTD.to_vec(), true),
        ("fixture.pgn", FIXTURE.to_vec(), true),
        ("partial.pgn", PARTIAL.to_vec(), false),
        ("transpose.pgn.zst", zstd(TRANSPOSE), true),
        ("bad.pgn", BAD.to_vec(), true),
        ("transpose-again.pgn", TRANSPOSE.to_vec(), true),
    ]
}

fn policy(strict: bool) -> ImportPolicy {
    ImportPolicy {
        strict,
        ..ImportPolicy::default()
    }
}

fn catalogue_index(c: &Catalog) -> BTreeMap<[u8; 40], BTreeSet<Occurrence>> {
    let mut out: BTreeMap<[u8; 40], BTreeSet<Occurrence>> = BTreeMap::new();
    for v in c.active_versions() {
        let positions = c
            .trajectory(v.trajectory)
            .map(|t| t.positions.as_slice())
            .unwrap_or_default();
        for (ply, key) in positions.iter().enumerate() {
            if let Ok(ply) = u16::try_from(ply) {
                out.entry(*key.as_bytes())
                    .or_default()
                    .insert(Occurrence { version: v.id, ply });
            }
        }
    }
    out
}

#[test]
fn base_gives_the_same_results_as_the_catalogue() {
    let root = temp("same");
    Base::create(&root, [7; 16]).unwrap();
    let mut catalog = Catalog::new([7; 16]);
    let mut base = Base::open_writer(&root).unwrap();
    for (name, bytes, strict) in corpus() {
        catalog
            .import(&bytes[..], meta(name), &policy(strict))
            .unwrap();
        // A tiny budget: a segment and a generation after every record.
        let p = StorePolicy {
            import: policy(strict),
            batch_bytes: 1,
        };
        base.import(&bytes[..], meta(name), &p).unwrap();
    }
    base.flush().unwrap();
    let generation = base.generation();
    assert!(generation > 5, "many generations: {generation}");
    drop(base);

    // Reopened from disk: nothing is replayed, everything is there.
    let base = Base::open(&root).unwrap();
    assert_eq!(base.generation(), generation);
    let journal = base.journal();
    assert_eq!(journal.len(), catalog.journal().len());
    for (b, c) in journal.iter().zip(catalog.journal()) {
        assert_eq!(
            (
                b.source,
                b.published,
                b.already_published,
                b.rejected,
                b.aborted
            ),
            (
                c.source.0,
                c.published,
                c.already_published,
                c.rejected,
                c.aborted
            ),
            "{}",
            b.origin
        );
    }
    assert!(
        journal.iter().any(|j| j.aborted),
        "the strict import of bad.pgn is aborted"
    );
    assert!(
        journal
            .iter()
            .any(|j| j.already_published == 0 && j.origin == "transpose-again.pgn")
    );

    // Versions: same identifiers, games, trajectories, tags, bytes, metadata.
    let mut versions = 0;
    for v in catalog.active_versions() {
        versions += 1;
        let s = base.version(v.id).unwrap().unwrap();
        assert_eq!(
            (s.game, s.trajectory, s.observation),
            (v.game, v.trajectory, v.observation)
        );
        assert_eq!(
            (s.partial, &s.termination, &s.tags),
            (v.partial, &v.termination, &v.tags)
        );
        assert_eq!(base.version_meta(&s).unwrap(), v.meta, "meta of {:?}", v.id);
        let exact = catalog.observation_bytes(v.observation).unwrap();
        assert_eq!(
            base.version_bytes(&s).unwrap(),
            exact.as_ref(),
            "bytes of {:?}",
            v.id
        );
        let t = base.trajectory(v.trajectory).unwrap().unwrap();
        assert_eq!(t.moves, catalog.trajectory(v.trajectory).unwrap().moves);
        assert_eq!(base.versions_of_game(v.game).unwrap(), vec![v.id]);
    }
    assert!(versions > 10);
    let stats = base.stats().unwrap();
    assert_eq!(stats.versions, versions);
    assert_eq!(stats.trajectories, catalog.trajectory_count() as u64);

    // Position index: equality of sets for every position (G02).
    let expected = catalogue_index(&catalog);
    let total: usize = expected.values().map(BTreeSet::len).sum();
    for (key, occurrences) in &expected {
        let key = gpv_core::position::PositionKey::from_bytes(key).unwrap();
        let got: BTreeSet<Occurrence> = base.occurrences(&key).unwrap().into_iter().collect();
        assert_eq!(&got, occurrences, "position {}", key.fen_fields());
    }
    // ...and no occurrence that the catalogue does not have.
    let distinct_trajectory_occurrences: u64 = stats.position_occurrences;
    let mut by_trajectory = 0_u64;
    for t in 0..catalog.trajectory_count() as u64 {
        by_trajectory += catalog
            .trajectory(gpv_core::catalog::TrajectoryId(t))
            .unwrap()
            .positions
            .len() as u64;
    }
    assert_eq!(distinct_trajectory_occurrences, by_trajectory);
    assert!(
        total as u64 >= by_trajectory,
        "shared trajectories count once per version"
    );
    assert!(base.verify().unwrap().is_empty());
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn reimport_is_idempotent_and_a_second_writer_is_refused() {
    let root = temp("idem");
    Base::create(&root, [1; 16]).unwrap();
    assert!(
        Base::create(&root, [1; 16]).is_err(),
        "never over an existing base"
    );
    let mut base = Base::open_writer(&root).unwrap();
    assert!(matches!(Base::open_writer(&root), Err(StoreError::Locked)));
    // Readers are not blocked by the writer.
    assert!(Base::open(&root).is_ok());
    let p = StorePolicy::default();
    base.import(TRANSPOSE, meta("t.pgn"), &p).unwrap();
    base.flush().unwrap();
    base.import(TRANSPOSE, meta("t.pgn"), &p).unwrap();
    base.flush().unwrap();
    let j = base.journal();
    assert_eq!(
        (j[0].published, j[1].published, j[1].already_published),
        (4, 0, 4)
    );
    assert!(j[1].source_reused);
    // Same bytes from another origin: another source, other games, the
    // same trajectories (DQ02).
    base.import(TRANSPOSE, meta("copy.pgn"), &p).unwrap();
    base.flush().unwrap();
    let s = base.stats().unwrap();
    assert_eq!((s.sources, s.versions, s.trajectories), (2, 8, 3));
    assert_eq!(
        s.source_bytes,
        TRANSPOSE.len() as u64,
        "one blob for both sources"
    );
    drop(base);
    assert!(
        Base::open_writer(&root).is_ok(),
        "lock released with the writer"
    );
    let read_only = Base::open(&root).unwrap();
    let mut ro = read_only;
    assert!(ro.flush().is_ok(), "nothing pending");
    assert!(ro.import(TRANSPOSE, meta("x"), &p).is_err(), "read-only");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn damaged_files_are_reported_not_repaired() {
    let root = temp("damage");
    Base::create(&root, [2; 16]).unwrap();
    let mut base = Base::open_writer(&root).unwrap();
    base.import(TRANSPOSE, meta("t.pgn"), &StorePolicy::default())
        .unwrap();
    base.flush().unwrap();
    drop(base);
    let seg = std::fs::read_dir(root.join("segments"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let good = std::fs::read(&seg).unwrap();
    // Truncated segment: the base does not open.
    std::fs::write(&seg, &good[..good.len() - 3]).unwrap();
    assert!(matches!(Base::open(&root), Err(StoreError::Corrupt(_))));
    // A flipped byte anywhere in the segment is detected: by the opening
    // checks if it hits what opening reads, by verify otherwise. Never a
    // silent result (T05).
    for at in (32..good.len() - 28).step_by(7) {
        let mut bad = good.clone();
        bad[at] ^= 0xFF;
        std::fs::write(&seg, &bad).unwrap();
        match Base::open(&root) {
            Err(e) => assert!(matches!(e, StoreError::Corrupt(_)), "byte {at}: {e}"),
            Ok(base) => assert!(!base.verify().unwrap().is_empty(), "byte {at} undetected"),
        }
    }
    // A changed source is reported by its SHA-256.
    std::fs::write(&seg, &good).unwrap();
    let src = std::fs::read_dir(root.join("sources"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    std::fs::write(&src, b"changed").unwrap();
    let problems = Base::open(&root).unwrap().verify().unwrap();
    assert_eq!(problems.len(), 1, "{problems:?}");
    let _ = std::fs::remove_dir_all(&root);
}
