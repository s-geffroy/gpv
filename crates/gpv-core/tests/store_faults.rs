//! S2.2: reliability of the durable base (T03, T05, T07, FIN09, FIN10).
//! An interruption at any step of the publication protocol leaves
//! generation N or N+1, never a mix; damage is reported, never repaired
//! silently; recovery is explicit.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use gpv_core::catalog::SourceMeta;
use gpv_core::fen::import_classical;
use gpv_core::position::{PositionKey, RuleFamily};
use gpv_core::store::{Base, FaultPoint, Occurrence, OperationStatus, StoreError, StorePolicy};
use sha2::{Digest, Sha256};

const FIRST: &[u8] = b"[Event \"A\"]\n[Result \"*\"]\n\n1. e4 e5 2. Nf3 Nc6 *\n\n\
[Event \"B\"]\n[Result \"*\"]\n\n1. d4 d5 2. c4 e6 *\n";
const SECOND: &[u8] = b"[Event \"C\"]\n[Result \"*\"]\n\n1. Nf3 Nc6 2. e4 e5 *\n\n\
[Event \"D\"]\n[Result \"1-0\"]\n\n1. e4 c5 2. Nf3 d6 3. d4 cxd4 1-0\n\n\
[Event \"E\"]\n[Result \"*\"]\n\n1. e4 e5 2. Nf3 Nc6 3. Bb5 *\n";

const POINTS: [FaultPoint; 5] = [
    FaultPoint::SegmentPartial,
    FaultPoint::SegmentSynced,
    FaultPoint::SegmentPublished,
    FaultPoint::ManifestPublished,
    FaultPoint::CurrentPublished,
];

fn temp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("gpv-faults-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    d
}

fn meta(origin: &str) -> SourceMeta {
    SourceMeta {
        origin: origin.into(),
        ..SourceMeta::default()
    }
}

fn sha(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

fn key(fen: &str) -> PositionKey {
    let board = import_classical(fen).map(|f| f.board).unwrap_or_default();
    PositionKey::new(&board, RuleFamily::Classical)
}

/// Results that must not depend on how the base was built.
type Fingerprint = (u64, u64, u64, Vec<BTreeSet<Occurrence>>);

fn try_fingerprint(base: &Base) -> Result<Fingerprint, StoreError> {
    let stats = base.stats()?;
    let probes = [
        "r1bqkbnr/pppp1ppp/2n5/4p3/4P3/5N2/PPPP1PPP/RNBQKB1R w KQkq - 2 3",
        "rnbqkbnr/pp2pppp/3p4/2p5/3PP3/5N2/PPP2PPP/RNBQKB1R b KQkq - 0 3",
        "rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1",
    ];
    let mut occ = Vec::new();
    for f in probes {
        occ.push(base.occurrences(&key(f))?.into_iter().collect());
    }
    Ok((
        stats.versions,
        stats.trajectories,
        stats.position_occurrences,
        occ,
    ))
}

#[track_caller]
fn fingerprint(base: &Base) -> Fingerprint {
    match try_fingerprint(base) {
        Ok(f) => f,
        Err(e) => unreachable!("fingerprint: {e}"),
    }
}

fn try_base_with_first(root: &Path) -> Result<Base, StoreError> {
    Base::create(root, [3; 16])?;
    let mut base = Base::open_writer(root)?;
    base.import(FIRST, meta("first.pgn"), &StorePolicy::default())?;
    base.flush()?;
    Ok(base)
}

#[track_caller]
fn base_with_first(root: &Path) -> Base {
    match try_base_with_first(root) {
        Ok(b) => b,
        Err(e) => unreachable!("base: {e}"),
    }
}

#[test]
fn an_interruption_at_every_step_leaves_n_or_n_plus_1() {
    // Reference: no fault.
    let reference_root = temp("ref");
    let mut reference = base_with_first(&reference_root);
    reference
        .import(SECOND, meta("second.pgn"), &StorePolicy::default())
        .unwrap();
    reference.flush().unwrap();
    let expected = fingerprint(&reference);
    drop(reference);

    for point in POINTS {
        let root = temp(&format!("{point:?}"));
        let mut base = base_with_first(&root);
        let n = base.generation();
        let before = fingerprint(&Base::open(&root).unwrap());
        base.import(SECOND, meta("second.pgn"), &StorePolicy::default())
            .unwrap();
        base.inject_fault(Some(point));
        assert!(base.flush().is_err(), "{point:?}");
        // The process "dies": its lock goes with it.
        drop(base);

        let reopened = Base::open(&root).unwrap();
        let durable = point == FaultPoint::CurrentPublished;
        assert_eq!(
            reopened.generation(),
            if durable { n + 1 } else { n },
            "{point:?}"
        );
        assert!(reopened.verify().unwrap().is_empty(), "{point:?}");
        // Never a mix: exactly N, or exactly N+1.
        let now = fingerprint(&reopened);
        assert_eq!(
            now,
            if durable { expected.clone() } else { before },
            "{point:?}"
        );
        // A lost answer is not a failure: the status is determinable.
        let status = reopened
            .operation_status(&sha(SECOND), "second.pgn")
            .unwrap();
        if durable {
            assert!(
                matches!(status, OperationStatus::Durable(ref j) if j.published == 3),
                "{status:?}"
            );
        } else {
            assert_eq!(status, OperationStatus::Unknown, "{point:?}");
        }
        // What the interrupted writer left is reported, not read.
        if !matches!(point, FaultPoint::CurrentPublished) {
            assert!(!reopened.leftovers().unwrap().is_empty(), "{point:?}");
        }
        drop(reopened);

        // Importing the same source again completes the operation,
        // whatever the step: same results as without the fault.
        let mut writer = Base::open_writer(&root).unwrap();
        writer
            .import(SECOND, meta("second.pgn"), &StorePolicy::default())
            .unwrap();
        writer.flush().unwrap();
        assert_eq!(fingerprint(&writer), expected, "{point:?}");
        let last = writer.journal().last().cloned().unwrap();
        if durable {
            assert_eq!((last.published, last.already_published), (0, 3));
        } else {
            assert_eq!((last.published, last.already_published), (3, 0));
        }
        assert!(writer.verify().unwrap().is_empty());
        drop(writer);
        let _ = std::fs::remove_dir_all(&root);
    }
    let _ = std::fs::remove_dir_all(&reference_root);
}

#[test]
fn a_source_spread_over_generations_is_incomplete_until_reimported() {
    let root = temp("spread");
    let mut base = base_with_first(&root);
    let tiny = StorePolicy {
        batch_bytes: 1,
        ..StorePolicy::default()
    };
    base.import(SECOND, meta("second.pgn"), &tiny).unwrap();
    // Two of its three records were published by full batches; the last
    // one, with the journal entry, is lost.
    base.inject_fault(Some(FaultPoint::ManifestPublished));
    assert!(base.flush().is_err());
    drop(base);
    let reopened = Base::open(&root).unwrap();
    let status = reopened
        .operation_status(&sha(SECOND), "second.pgn")
        .unwrap();
    assert!(
        matches!(status, OperationStatus::Incomplete { observations } if observations >= 1),
        "{status:?}"
    );
    drop(reopened);
    let mut writer = Base::open_writer(&root).unwrap();
    writer.import(SECOND, meta("second.pgn"), &tiny).unwrap();
    writer.flush().unwrap();
    let j = writer.journal().last().cloned().unwrap();
    assert_eq!(j.published + j.already_published, 3);
    assert!(j.already_published >= 1);
    assert_eq!(writer.stats().unwrap().versions, 5);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_full_disk_refuses_before_writing() {
    let root = temp("full");
    let mut base = base_with_first(&root);
    let n = base.generation();
    base.import(SECOND, meta("second.pgn"), &StorePolicy::default())
        .unwrap();
    base.set_disk_reserve(u64::MAX / 2);
    match base.flush() {
        Err(StoreError::DiskFull { needed, available }) => assert!(needed > available),
        other => panic!("expected DiskFull, got {other:?}"),
    }
    // Nothing written: no leftover, generation N, the batch is still
    // pending and publishes once space is back.
    assert!(base.leftovers().unwrap().is_empty());
    assert_eq!(Base::open(&root).unwrap().generation(), n);
    assert!(
        base.import(SECOND, meta("again.pgn"), &StorePolicy::default())
            .is_err(),
        "a new import is refused too"
    );
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn readers_keep_their_generation_while_the_writer_publishes() {
    let root = temp("snapshot");
    let mut writer = base_with_first(&root);
    let reader = Base::open(&root).unwrap();
    let at_n = fingerprint(&reader);
    for (i, text) in [SECOND, FIRST].iter().enumerate() {
        writer
            .import(
                *text,
                meta(&format!("more-{i}.pgn")),
                &StorePolicy::default(),
            )
            .unwrap();
        writer.flush().unwrap();
        // The old reader still answers for its generation (T03).
        assert_eq!(fingerprint(&reader), at_n);
    }
    let fresh = Base::open(&root).unwrap();
    assert_eq!(fresh.generation(), reader.generation() + 2);
    assert_ne!(fingerprint(&fresh), at_n);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn damaged_manifests_are_refused_and_recovery_is_explicit() {
    let root = temp("manifest");
    let mut base = base_with_first(&root);
    base.import(SECOND, meta("second.pgn"), &StorePolicy::default())
        .unwrap();
    base.flush().unwrap();
    let n = base.generation();
    let expected = fingerprint(&base);
    drop(base);
    let current = root.join("CURRENT");
    let manifest = root.join("manifests").join(format!("MANIFEST-{n:020}"));
    let good = std::fs::read(&manifest).unwrap();
    let text = String::from_utf8(good.clone()).unwrap();

    // Truncated manifest, inconsistent name, segments out of order,
    // unknown versions: refused, never read as something else.
    let cases: Vec<(Vec<u8>, &str)> = vec![
        (good[..good.len() / 2].to_vec(), "corrupt"),
        (
            text.replacen(&format!("\"generation\": {n}"), "\"generation\": 1", 1)
                .into_bytes(),
            "corrupt",
        ),
        (
            text.replacen(
                "\"format_version\": [\n    0,\n    2\n  ]",
                "\"format_version\": [\n    0,\n    9\n  ]",
                1,
            )
            .into_bytes(),
            "version",
        ),
        (
            text.replacen(
                "\"format_version\": [\n    0,\n    2\n  ]",
                "\"format_version\": [\n    1,\n    0\n  ]",
                1,
            )
            .into_bytes(),
            "version",
        ),
    ];
    for (bytes, kind) in cases {
        assert_ne!(bytes, good, "the case changes the manifest");
        std::fs::write(&manifest, &bytes).unwrap();
        match (Base::open(&root), kind) {
            (Err(StoreError::Corrupt(_)), "corrupt") | (Err(StoreError::Version(_)), "version") => {
            }
            (other, _) => panic!("{kind}: {:?}", other.map(|b| b.generation())),
        }
    }
    std::fs::write(&manifest, &good).unwrap();

    // CURRENT damaged or missing: an error, no silent fall back to N-1.
    for bad in [
        &b"garbage"[..],
        b"MANIFEST-00000000000000000099\n",
        b"\xff\xfe",
    ] {
        std::fs::write(&current, bad).unwrap();
        assert!(matches!(Base::open(&root), Err(StoreError::Corrupt(_))));
    }
    std::fs::remove_file(&current).unwrap();
    assert!(matches!(Base::open(&root), Err(StoreError::Corrupt(_))));

    // Explicit recovery: the candidates are listed with what they hold.
    let candidates = Base::recovery_candidates(&root).unwrap();
    assert_eq!(
        candidates.iter().map(|c| c.generation).collect::<Vec<_>>(),
        (0..=n).rev().collect::<Vec<_>>()
    );
    assert!(
        candidates
            .iter()
            .all(|c| c.problems.is_empty() && !c.current)
    );
    // Recovering to N restores exactly N; nothing is lost.
    assert!(Base::recover(&root, n).unwrap().is_empty());
    assert_eq!(fingerprint(&Base::open(&root).unwrap()), expected);
    // Going back to N-1 is possible only explicitly, and reports the
    // operations it leaves out; their files are kept.
    let lost = Base::recover(&root, n - 1).unwrap();
    assert_eq!(lost.len(), 1);
    assert_eq!(lost.first().map(|j| j.origin.as_str()), Some("second.pgn"));
    let back = Base::open(&root).unwrap();
    assert_eq!(back.generation(), n - 1);
    assert!(!back.leftovers().unwrap().is_empty(), "N's files are kept");
    drop(back);
    // A damaged generation is refused as a recovery target.
    let seg = std::fs::read_dir(root.join("segments"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .max()
        .unwrap();
    let mut bytes = std::fs::read(&seg).unwrap();
    let at = bytes.len() / 2;
    bytes[at] ^= 0xFF;
    std::fs::write(&seg, &bytes).unwrap();
    assert!(Base::recover(&root, n).is_err());
    assert_eq!(Base::open(&root).unwrap().generation(), n - 1);
    let _ = std::fs::remove_dir_all(&root);
}

/// Fingerprint with version identifiers replaced by their rank among the
/// base's versions: equal results, whatever gaps the identifiers have.
fn dense(base: &Base) -> Fingerprint {
    let (v, t, o, occ) = fingerprint(base);
    let ids = match base.version_ids() {
        Ok(ids) => ids,
        Err(e) => unreachable!("version ids: {e}"),
    };
    let occ = occ
        .into_iter()
        .map(|set| {
            set.into_iter()
                .map(|x| Occurrence {
                    version: gpv_core::catalog::VersionId(
                        u64::try_from(ids.partition_point(|i| *i < x.version)).unwrap_or(u64::MAX),
                    ),
                    ply: x.ply,
                })
                .collect()
        })
        .collect();
    (v, t, o, occ)
}

/// An I/O error at any step, with the writer kept alive (an application
/// does not die on an error): the next attempt on the same writer either
/// completes exactly, or is refused; it never corrupts. A failure after
/// `CURRENT` was published (answer lost) leaves a durable operation that
/// the retry recognises.
#[test]
fn a_writer_that_survives_an_error_stays_correct() {
    let reference_root = temp("alive-ref");
    let mut reference = base_with_first(&reference_root);
    reference
        .import(SECOND, meta("second.pgn"), &StorePolicy::default())
        .unwrap();
    reference.flush().unwrap();
    let dense_expected = dense(&reference);
    drop(reference);
    for point in POINTS {
        let root = temp(&format!("alive-{point:?}"));
        let mut base = base_with_first(&root);
        base.import(SECOND, meta("second.pgn"), &StorePolicy::default())
            .unwrap();
        base.inject_fault(Some(point));
        assert!(base.flush().is_err(), "{point:?}");
        base.inject_fault(None);
        // Retry with the same writer, as an application would.
        let retry = base
            .import(SECOND, meta("second.pgn"), &StorePolicy::default())
            .and_then(|()| base.flush());
        match retry {
            // Identifiers consumed by the failed attempt are not reused
            // (DQ01: never recycled): results are equal up to renumbering.
            Ok(()) => assert_eq!(dense(&base), dense_expected, "{point:?}"),
            Err(e) => {
                // Refused: the writer must be reopened. Nothing is lost.
                drop(base);
                let mut w = Base::open_writer(&root).unwrap();
                w.import(SECOND, meta("second.pgn"), &StorePolicy::default())
                    .unwrap();
                w.flush().unwrap();
                assert_eq!(dense(&w), dense_expected, "{point:?} after {e}");
                base = w;
            }
        }
        assert!(base.verify().unwrap().is_empty(), "{point:?}");
        drop(base);
        let reopened = Base::open(&root).unwrap();
        assert_eq!(dense(&reopened), dense_expected, "{point:?} reopened");
        assert!(reopened.verify().unwrap().is_empty(), "{point:?}");
        drop(reopened);
        let _ = std::fs::remove_dir_all(&root);
    }
    let _ = std::fs::remove_dir_all(&reference_root);
}

/// A curation operation interrupted at any step: the journal chain stays
/// whole, the state matches the journal, and the operation is durable
/// exactly when `CURRENT` was published.
#[test]
fn an_interrupted_curation_operation_is_all_or_nothing() {
    use gpv_core::catalog::VersionId;
    use gpv_core::curation::{Actor, Color};
    let actor = Actor {
        author: "op".into(),
        reason: "fault".into(),
    };
    for point in POINTS {
        let root = temp(&format!("cur-{point:?}"));
        let mut base = base_with_first(&root);
        let p = base.create_player(base.generation(), &actor).unwrap();
        let n = base.generation();
        base.inject_fault(Some(point));
        // "A" has no White tag: mention 0 is unknown; game "B" neither.
        // Use the player creation itself as the interrupted operation.
        assert!(base.create_player(n, &actor).is_err(), "{point:?}");
        drop(base);
        let reopened = Base::open(&root).unwrap();
        let durable = point == FaultPoint::CurrentPublished;
        assert_eq!(
            reopened.generation(),
            if durable { n + 1 } else { n },
            "{point:?}"
        );
        let journal = reopened.curation_journal().unwrap();
        assert_eq!(journal.len(), if durable { 2 } else { 1 }, "{point:?}");
        assert_eq!(
            reopened.players().unwrap().len(),
            journal.len(),
            "{point:?}"
        );
        assert!(reopened.verify().unwrap().is_empty(), "{point:?}");
        drop(reopened);
        // The writer continues: next identifiers do not collide.
        let mut w = Base::open_writer(&root).unwrap();
        let q = w.create_player(w.generation(), &actor).unwrap();
        assert!(q > p);
        assert!(
            w.attribution(VersionId(0), Color::White, 0)
                .unwrap()
                .is_none()
        );
        assert_eq!(
            w.curation_journal().unwrap().len(),
            if durable { 3 } else { 2 }
        );
        drop(w);
        let _ = std::fs::remove_dir_all(&root);
    }
}

const THIRD: &[u8] = b"[Event \"F\"]\n[Result \"0-1\"]\n\n1. c4 e5 2. Nc3 Nf6 0-1\n";

/// Every file of `dir` (one level): name → SHA-256.
fn files(dir: &Path) -> std::collections::BTreeMap<String, [u8; 32]> {
    std::fs::read_dir(dir)
        .map(|rd| {
            rd.filter_map(Result::ok)
                .filter(|e| e.path().is_file())
                .map(|e| {
                    let bytes = std::fs::read(e.path()).unwrap_or_default();
                    (e.file_name().to_string_lossy().into_owned(), sha(&bytes))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Review 2026-12-10, ROB-R1: an error after `CURRENT` was published, on
/// a writer that lives on, then a *different* operation. Before, the
/// writer stayed at N and published N+1 again over the durable one: the
/// first operation was lost without a word. Now it follows the disk.
#[test]
fn an_error_after_current_never_costs_a_durable_generation() {
    let root = temp("after-current");
    let mut base = base_with_first(&root);
    let n = base.generation();
    base.import(SECOND, meta("second.pgn"), &StorePolicy::default())
        .unwrap();
    base.inject_fault(Some(FaultPoint::CurrentPublished));
    assert!(base.flush().is_err());
    base.inject_fault(None);
    assert_eq!(base.generation(), n + 1, "the writer follows CURRENT");
    let durable = files(&root.join("manifests"));
    let segments = files(&root.join("segments"));

    base.import(THIRD, meta("third.pgn"), &StorePolicy::default())
        .unwrap();
    base.flush().unwrap();
    assert_eq!(base.generation(), n + 2);
    // N+1 and its segments are untouched.
    let now = files(&root.join("manifests"));
    for (name, h) in &durable {
        assert_eq!(now.get(name), Some(h), "{name} rewritten");
    }
    let now = files(&root.join("segments"));
    for (name, h) in &segments {
        assert_eq!(now.get(name), Some(h), "{name} rewritten");
    }
    drop(base);

    let reopened = Base::open(&root).unwrap();
    assert_eq!(reopened.generation(), n + 2);
    assert!(reopened.verify().unwrap().is_empty());
    for (bytes, origin) in [(SECOND, "second.pgn"), (THIRD, "third.pgn")] {
        let status = reopened.operation_status(&sha(bytes), origin).unwrap();
        assert!(
            matches!(status, OperationStatus::Durable(_)),
            "{origin}: {status:?}"
        );
    }
    assert_eq!(reopened.stats().unwrap().versions, 2 + 3 + 1);
    drop(reopened);
    let _ = std::fs::remove_dir_all(&root);
}

/// Review 2026-12-10, ROB-R6: after `recover` to N-1, the next write
/// publishes generation N again. The files of the abandoned N are set
/// aside under `abandoned/`, byte for byte, never overwritten; they are
/// listed by `leftovers`, and a purge removes them.
#[test]
fn files_of_an_abandoned_generation_are_set_aside_not_overwritten() {
    let root = temp("abandoned");
    let mut base = base_with_first(&root);
    base.import(SECOND, meta("second.pgn"), &StorePolicy::default())
        .unwrap();
    base.flush().unwrap();
    let n = base.generation();
    drop(base);
    let manifests = files(&root.join("manifests"));
    let segments = files(&root.join("segments"));

    let lost = Base::recover(&root, n - 1).unwrap();
    assert_eq!(lost.len(), 1);
    let mut w = Base::open_writer(&root).unwrap();
    w.import(THIRD, meta("third.pgn"), &StorePolicy::default())
        .unwrap();
    w.flush().unwrap();
    assert_eq!(w.generation(), n, "same number, new content");
    assert!(w.verify().unwrap().is_empty());

    // Every file the abandoned N had is still somewhere, same bytes.
    let mut kept = files(&root.join("manifests"));
    kept.extend(files(&root.join("segments")));
    let mut aside: Vec<[u8; 32]> = files(&root.join("abandoned").join("manifests"))
        .into_values()
        .collect();
    aside.extend(files(&root.join("abandoned").join("segments")).into_values());
    for (name, h) in manifests.iter().chain(&segments) {
        assert!(
            kept.get(name) == Some(h) || aside.contains(h),
            "{name}: lost"
        );
    }
    assert!(!aside.is_empty(), "N's manifest and segment were set aside");
    let left = w.leftovers().unwrap();
    assert!(
        left.iter().any(|l| l.starts_with("abandoned/manifests/")),
        "{left:?}"
    );
    drop(w);
    let reopened = Base::open(&root).unwrap();
    let st = |b, o| reopened.operation_status(&sha(b), o).unwrap();
    assert!(matches!(
        st(THIRD, "third.pgn"),
        OperationStatus::Durable(_)
    ));
    assert_eq!(st(SECOND, "second.pgn"), OperationStatus::Unknown);
    drop(reopened);
    let _ = std::fs::remove_dir_all(&root);
}
