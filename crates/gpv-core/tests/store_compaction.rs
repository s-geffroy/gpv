//! S2.3: compaction, collection of unreferenced files, identifier
//! boundaries 2^32 and 2^40 (T04, FIN08, FIN10, P05, P06). Identities and
//! results are unchanged by compaction; nothing a retained generation
//! references is collected.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use gpv_core::catalog::{Catalog, GameId, ImportPolicy, SourceMeta};
use gpv_core::position::PositionKey;
use gpv_core::store::{Base, FaultPoint, Occurrence, StoreError, StorePolicy};

const EDGE: &[u8] = include_bytes!("../../../tests/fixtures/scid/edge.pgn");
const FIXTURE: &[u8] = include_bytes!("../../../tests/oracle/gtp-0.2.0/fixture.pgn");
const PARTIAL: &[u8] = include_bytes!("../../../tests/oracle/gtp-0.2.0/partial.pgn");
const TRANSPOSE: &[u8] = b"[Event \"T1\"]\n[Result \"*\"]\n\n1. e4 e5 2. Nf3 Nc6 *\n\n\
[Event \"T2\"]\n[Result \"*\"]\n\n1. Nf3 Nc6 2. e4 e5 *\n\n\
[Event \"T3\"]\n[Result \"*\"]\n\n1. e4 e5 2. Nf3 Nc6 *\n\n\
[Event \"T4\"]\n[Result \"1/2-1/2\"]\n\n1. Nf3 Nf6 2. Ng1 Ng8 3. Nf3 Nf6 4. Ng1 Ng8 1/2-1/2\n";

fn temp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("gpv-compact-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    d
}

fn meta(origin: &str) -> SourceMeta {
    SourceMeta {
        origin: origin.into(),
        ..SourceMeta::default()
    }
}

fn corpus() -> Vec<(&'static str, &'static [u8])> {
    vec![
        ("edge.pgn", EDGE),
        ("fixture.pgn", FIXTURE),
        ("partial.pgn", PARTIAL),
        ("transpose.pgn", TRANSPOSE),
        ("transpose-again.pgn", TRANSPOSE),
    ]
}

fn partial_policy(batch_bytes: usize) -> StorePolicy {
    StorePolicy {
        import: ImportPolicy {
            strict: false,
            ..ImportPolicy::default()
        },
        batch_bytes,
    }
}

/// Every key of the corpus, from the in-memory reference model.
fn corpus_keys() -> Result<BTreeSet<[u8; 40]>, String> {
    let mut c = Catalog::new([5; 16]);
    for (name, bytes) in corpus() {
        c.import(bytes, meta(name), &partial_policy(0).import)
            .map_err(|e| e.to_string())?;
    }
    let mut keys = BTreeSet::new();
    for v in c.active_versions() {
        if let Some(t) = c.trajectory(v.trajectory) {
            keys.extend(t.positions.iter().map(|k| *k.as_bytes()));
        }
    }
    Ok(keys)
}

/// What compaction must not change: every version (game, trajectory,
/// observation, tags, bytes), every trajectory, every occurrence set.
#[derive(Debug, PartialEq, Eq)]
struct Everything {
    versions: Vec<String>,
    occurrences: BTreeMap<[u8; 40], BTreeSet<Occurrence>>,
    journal: usize,
    sources: usize,
}

fn everything(base: &Base, keys: &BTreeSet<[u8; 40]>) -> Result<Everything, StoreError> {
    let mut versions = Vec::new();
    for id in base.version_ids()? {
        let v = base
            .version(id)?
            .ok_or_else(|| StoreError::Corrupt(String::from("listed version missing")))?;
        let t = base.trajectory(v.trajectory)?;
        let bytes = base.version_bytes(&v)?;
        let games = base.versions_of_game(GameId(v.game.0))?;
        versions.push(format!("{v:?} {t:?} {bytes:?} {games:?}"));
    }
    if versions.len() as u64 != base.stats()?.versions {
        return Err(StoreError::Corrupt(String::from("version count")));
    }
    let mut occurrences = BTreeMap::new();
    for k in keys {
        let key = PositionKey::from_bytes(k).map_err(|e| StoreError::Corrupt(e.to_string()))?;
        occurrences.insert(*k, base.occurrences(&key)?.into_iter().collect());
    }
    Ok(Everything {
        versions,
        occurrences,
        journal: base.journal().len(),
        sources: base.sources().count(),
    })
}

fn without_generations(mut e: Everything) -> Everything {
    for v in &mut e.versions {
        let mut out = String::new();
        let mut rest = v.as_str();
        while let Some(i) = rest.find("generation: ") {
            out.push_str(rest.get(..i.saturating_add(12)).unwrap_or_default());
            rest = rest.get(i.saturating_add(12)..).unwrap_or_default();
            rest = rest.trim_start_matches(|c: char| c.is_ascii_digit());
        }
        out.push_str(rest);
        *v = out;
    }
    e
}

/// A base of many small segments (one generation per record).
fn many_segments(root: &Path, floor: u64) -> Result<Base, StoreError> {
    Base::create(root, [9; 16])?;
    let mut base = Base::open_writer(root)?;
    base.set_counter_floor(floor);
    for (name, bytes) in corpus() {
        base.import(bytes, meta(name), &partial_policy(1))?;
    }
    base.flush()?;
    Ok(base)
}

fn files(root: &Path, dir: &str) -> usize {
    std::fs::read_dir(root.join(dir)).map_or(0, Iterator::count)
}

#[test]
fn compaction_keeps_identities_and_results() {
    let keys = corpus_keys().unwrap();
    let root = temp("same");
    let mut base = many_segments(&root, 0).unwrap();
    let segments = base.stats().unwrap().segments;
    assert!(segments > 10, "{segments}");
    let before = everything(&base, &keys).unwrap();
    let size_before = base.stats().unwrap().segment_bytes;

    // Selective compaction first: three segments into one.
    let seqs: Vec<u64> = vec![2, 3, 4];
    let c = base.compact(Some(&seqs)).unwrap();
    assert_eq!(c.inputs, seqs);
    assert_eq!(base.stats().unwrap().segments, segments - 2);
    assert_eq!(everything(&base, &keys).unwrap(), before);
    assert!(base.compact(Some(&[2])).is_err(), "replaced segment");

    // Then everything into one segment.
    let c = base.compact(None).unwrap();
    assert_eq!(base.stats().unwrap().segments, 1);
    assert!(c.output_bytes < c.input_bytes);
    assert_eq!(everything(&base, &keys).unwrap(), before);
    assert!(base.verify().unwrap().is_empty());
    drop(base);

    // Reopened from disk: same, and the history says what happened.
    let reopened = Base::open(&root).unwrap();
    assert_eq!(everything(&reopened, &keys).unwrap(), before);
    assert!(reopened.stats().unwrap().segment_bytes < size_before);
    assert_eq!(reopened.compactions().len(), 2);
    drop(reopened);

    // Imports go on after a compaction, with the same identities as a
    // base that was never compacted.
    let mut base = Base::open_writer(&root).unwrap();
    base.import(TRANSPOSE, meta("after.pgn"), &partial_policy(1 << 20))
        .unwrap();
    base.flush().unwrap();
    let other = temp("never");
    let mut never = many_segments(&other, 0).unwrap();
    never
        .import(TRANSPOSE, meta("after.pgn"), &partial_policy(1 << 20))
        .unwrap();
    never.flush().unwrap();
    // Same identities; only the generation that published the new
    // versions differs (each compaction is a generation).
    assert_eq!(
        without_generations(everything(&base, &keys).unwrap()),
        without_generations(everything(&never, &keys).unwrap())
    );
    let _ = std::fs::remove_dir_all(&root);
    let _ = std::fs::remove_dir_all(&other);
}

#[test]
fn an_interrupted_compaction_changes_no_result() {
    let keys = corpus_keys().unwrap();
    for point in [
        FaultPoint::SegmentPartial,
        FaultPoint::SegmentSynced,
        FaultPoint::SegmentPublished,
        FaultPoint::ManifestPublished,
        FaultPoint::CurrentPublished,
    ] {
        let root = temp(&format!("fault-{point:?}"));
        let mut base = many_segments(&root, 0).unwrap();
        let n = base.generation();
        let before = everything(&base, &keys).unwrap();
        base.inject_fault(Some(point));
        assert!(base.compact(None).is_err());
        drop(base);
        let reopened = Base::open(&root).unwrap();
        let done = point == FaultPoint::CurrentPublished;
        assert_eq!(reopened.generation(), if done { n + 1 } else { n });
        assert!(reopened.verify().unwrap().is_empty(), "{point:?}");
        assert_eq!(everything(&reopened, &keys).unwrap(), before, "{point:?}");
        drop(reopened);
        // Compacting again succeeds and still changes nothing.
        let mut writer = Base::open_writer(&root).unwrap();
        writer.compact(None).unwrap();
        assert_eq!(everything(&writer, &keys).unwrap(), before, "{point:?}");
        let _ = std::fs::remove_dir_all(&root);
    }
}

#[test]
fn collection_removes_only_what_no_retained_generation_references() {
    let keys = corpus_keys().unwrap();
    let root = temp("collect");
    let mut base = many_segments(&root, 0).unwrap();
    let before = everything(&base, &keys).unwrap();
    let segments_before = files(&root, "segments");
    // A reader open before the compaction.
    let reader = Base::open(&root).unwrap();
    base.compact(None).unwrap();

    // Keeping two generations keeps the replaced segments.
    let dry = base.collect(2, false).unwrap();
    assert!(!dry.removed);
    assert!(
        dry.files.iter().all(|f| f.starts_with("manifests/")),
        "{:?}",
        dry.files
    );
    // Keeping one: the replaced segments go, sources stay (referenced).
    let plan = base.collect(1, false).unwrap();
    assert_eq!(
        plan.files
            .iter()
            .filter(|f| f.starts_with("segments/"))
            .count(),
        segments_before
    );
    assert!(plan.files.iter().all(|f| !f.starts_with("sources/")));
    assert_eq!(files(&root, "segments"), segments_before + 1, "dry run");
    let done = base.collect(1, true).unwrap();
    assert!(done.removed && done.bytes > 0);
    assert_eq!(files(&root, "segments"), 1);
    assert_eq!(files(&root, "manifests"), 1);
    assert!(base.verify().unwrap().is_empty());
    assert_eq!(everything(&base, &keys).unwrap(), before);
    // The reader opened on the old generation still reads: its segment
    // files are open (unix semantics; documented).
    #[cfg(unix)]
    assert_eq!(everything(&reader, &keys).unwrap(), before);
    drop(reader);
    // An orphan left by a crash is collected; a stray file in sources/
    // that no source references too.
    std::fs::write(root.join("tmp").join("orphan"), b"x").unwrap();
    std::fs::write(root.join("sources").join("00ff"), b"x").unwrap();
    let again = base.collect(1, true).unwrap();
    assert_eq!(again.files, vec!["sources/00ff", "tmp/orphan"]);
    assert!(base.collect(1, true).unwrap().files.is_empty());
    // In doubt, nothing is collected: an unreadable retained manifest.
    drop(base);
    let mut base = Base::open_writer(&root).unwrap();
    base.import(TRANSPOSE, meta("x.pgn"), &partial_policy(1 << 20))
        .unwrap();
    base.flush().unwrap();
    let g = base.generation();
    std::fs::write(
        root.join("manifests")
            .join(format!("MANIFEST-{:020}", g - 1)),
        b"{",
    )
    .unwrap();
    assert!(base.collect(2, true).is_err());
    assert!(files(&root, "manifests") >= 2);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn identifiers_beyond_2_32_and_2_40_work_end_to_end() {
    let keys = corpus_keys().unwrap();
    let reference_root = temp("small-ids");
    let reference = many_segments(&reference_root, 0).unwrap();
    let small = everything(&reference, &keys).unwrap();
    for floor in [(1_u64 << 32) - 3, (1_u64 << 40) - 3] {
        let root = temp(&format!("ids-{floor}"));
        let mut base = many_segments(&root, floor).unwrap();
        let big = everything(&base, &keys).unwrap();
        // Same structure, identifiers shifted across the boundary.
        assert_eq!(big.versions.len(), small.versions.len());
        assert_eq!(big.journal, small.journal);
        for (k, occ) in &small.occurrences {
            let shifted = big.occurrences.get(k).map(BTreeSet::len);
            assert_eq!(shifted, Some(occ.len()));
        }
        let ids: Vec<u64> = big
            .occurrences
            .values()
            .flatten()
            .map(|o| o.version.0)
            .collect();
        assert!(ids.iter().any(|id| *id < floor + 3) && ids.iter().any(|id| *id > floor + 3));
        assert!(ids.iter().all(|id| *id >= floor));
        // Compaction across the boundary changes nothing.
        base.compact(None).unwrap();
        assert_eq!(everything(&base, &keys).unwrap(), big);
        assert!(base.verify().unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }
    let _ = std::fs::remove_dir_all(&reference_root);
}

/// A source sent again (strict, then partial with the legal prefix kept,
/// as PGN Mentor in G3) rewrites the observations whose state changed in
/// a newer segment. A full compaction keeps the newest state, and changes
/// no identity nor result. Before the fix it refused the base
/// (`obs_by_source: key in two segments`, 6 December 2026).
#[test]
fn compaction_after_a_source_sent_again() -> Result<(), StoreError> {
    let root = temp("resent");
    Base::create(&root, [4; 16])?;
    let mut base = Base::open_writer(&root)?;
    let pgn: &[u8] = b"[Event \"ok1\"]\n[Result \"*\"]\n\n1. e4 e5 2. Nf3 *\n\n\
[Event \"bad\"]\n[Result \"*\"]\n\n1. e4 e5 2. Ke3 *\n\n\
[Event \"ok2\"]\n[Result \"*\"]\n\n1. d4 d5 *\n";
    // Strict: the illegal move rejects the record and nothing of the
    // source is published.
    let strict = StorePolicy::default();
    // The rejection is reported in the journal, not as an error.
    let _ = base.import(pgn, meta("resent.pgn"), &strict);
    base.flush()?;
    assert_eq!(base.stats()?.versions, 0);
    // Sent again, partial with the legal prefix: the three are published.
    let mut keep = partial_policy(1 << 20);
    keep.import.parse.illegal = gpv_core::pgn::game::IllegalMovePolicy::KeepPrefix;
    base.import(pgn, meta("resent.pgn"), &keep)?;
    base.flush()?;
    base.import(TRANSPOSE, meta("other.pgn"), &partial_policy(1 << 20))?;
    base.flush()?;
    assert_eq!(base.stats()?.versions, 7);
    let keys = corpus_keys()
        .map_err(StoreError::Corrupt)?
        .into_iter()
        .chain(keys_of(pgn))
        .collect::<BTreeSet<_>>();
    let before = without_generations(everything(&base, &keys)?);
    base.compact(None)?;
    assert_eq!(base.segment_sizes().len(), 1);
    let after = without_generations(everything(&base, &keys)?);
    assert_eq!(before.versions, after.versions);
    assert_eq!(before.occurrences, after.occurrences);
    assert!(base.verify()?.is_empty());
    drop(base);
    // Reopened: the newest observation states survived the merge.
    let base = Base::open(&root)?;
    assert_eq!(base.stats()?.versions, 7);
    assert_eq!(base.unpublished_records()?.not_published, 0);
    // The observations themselves, read back: none left "not published".
    assert_eq!(base.unpublished_by_scan()?.not_published, 0);
    let _ = std::fs::remove_dir_all(&root);
    Ok(())
}

fn keys_of(pgn: &[u8]) -> Vec<[u8; 40]> {
    let mut c = Catalog::new([6; 16]);
    let mut policy = ImportPolicy {
        strict: false,
        ..ImportPolicy::default()
    };
    policy.parse.illegal = gpv_core::pgn::game::IllegalMovePolicy::KeepPrefix;
    if c.import(pgn, meta("k"), &policy).is_err() {
        return Vec::new();
    }
    let mut keys = Vec::new();
    for v in c.active_versions() {
        if let Some(t) = c.trajectory(v.trajectory) {
            keys.extend(t.positions.iter().map(|k| *k.as_bytes()));
        }
    }
    keys
}
