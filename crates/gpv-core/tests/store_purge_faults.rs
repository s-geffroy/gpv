//! Review 2026-12-10, action 6 (DATA-1, ROB-R8, TEST-5, FON-C4): a purge
//! interrupted at every step of its publication, and after it; the
//! collection never keeps a generation older than the last purge; a
//! recovery never goes back before a purge; the time stamp can be purged.
//! Invented names only.

#[cfg(test)]
mod purge_faults {
    use std::collections::BTreeSet;
    use std::path::{Path, PathBuf};

    use gpv_core::catalog::{SourceMeta, VersionId};
    use gpv_core::store::purge::{PurgeMode, PurgeRequest, PurgeTarget};
    use gpv_core::store::{Base, FaultPoint, StorePolicy};

    const NAME: &str = "Zelinsky, Ana";
    const CORPUS: &[u8] =
        b"[Event \"Club\"]\n[White \"Zelinsky, Ana\"]\n[Black \"Morphy, Paul\"]\n\
    [Result \"1-0\"]\n[UTCDate \"2013.03.14\"]\n[UTCTime \"21:07:33\"]\n[WhiteElo \"2210\"]\n\n\
    1. e4 e5 2. Nf3 Nc6 1-0\n\n\
    [Event \"Open\"]\n[White \"Kieseritzky\"]\n[Black \"Anderssen\"]\n[Result \"*\"]\n\
    [UTCDate \"2013.03.15\"]\n[UTCTime \"10:00:00\"]\n\n1. d4 d5 *\n";

    const POINTS: [FaultPoint; 6] = [
        FaultPoint::SegmentPartial,
        FaultPoint::SegmentSynced,
        FaultPoint::SegmentPublished,
        FaultPoint::ManifestPublished,
        FaultPoint::CurrentPublished,
        FaultPoint::PurgeCleanup,
    ];

    fn temp(name: &str) -> PathBuf {
        let d =
            std::env::temp_dir().join(format!("gpv-purge-faults-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    /// A base with the corpus, published over two generations or more.
    fn base(root: &Path) -> Base {
        Base::create(root, [5; 16]).unwrap();
        let mut b = Base::open_writer(root).unwrap();
        b.import(
            CORPUS,
            SourceMeta {
                origin: "club.pgn".into(),
                ..SourceMeta::default()
            },
            &StorePolicy::default(),
        )
        .unwrap();
        b.flush().unwrap();
        b
    }

    fn request(b: &Base, drop_timestamp: bool) -> PurgeRequest {
        PurgeRequest {
            mode: PurgeMode::Anonymize,
            drop_elo: true,
            drop_timestamp,
            targets: b
                .sides_named(NAME)
                .unwrap()
                .into_iter()
                .map(|(version, color)| PurgeTarget::Side { version, color })
                .collect(),
            author: "op-1".into(),
        }
    }

    fn tags(b: &Base, v: u64) -> Vec<(String, String)> {
        b.version(VersionId(v))
            .unwrap()
            .unwrap()
            .tags
            .iter()
            .map(|t| (t.name.clone(), t.value.clone()))
            .collect()
    }

    fn manifests(root: &Path) -> BTreeSet<u64> {
        std::fs::read_dir(root.join("manifests"))
            .unwrap()
            .filter_map(|e| {
                e.unwrap()
                    .file_name()
                    .to_string_lossy()
                    .strip_prefix("MANIFEST-")
                    .and_then(|g| g.parse().ok())
            })
            .collect()
    }

    /// After a durable purge, only its generation and later ones remain once
    /// collected, and the name is gone from what the base answers.
    fn assert_purged(b: &Base, root: &Path) {
        let purge = b.purges().last().unwrap().generation;
        assert!(
            manifests(root).iter().all(|g| *g >= purge),
            "{:?}",
            manifests(root)
        );
        assert!(b.sides_named(NAME).unwrap().is_empty());
        assert!(tags(b, 0).iter().all(|(_, v)| v != NAME));
        assert!(b.verify().unwrap().is_empty());
    }

    #[test]
    fn a_purge_interrupted_anywhere_is_absent_or_finished_by_any_collect() {
        for point in POINTS {
            let root = temp(&format!("{point:?}"));
            let mut b = base(&root);
            let n = b.generation();
            let req = request(&b, false);
            b.inject_fault(Some(point));
            let r = b.purge(n, &req);
            drop(b);
            let mut w = Base::open_writer(&root).unwrap();
            match point {
                // Before `CURRENT`: no purge, nothing lost; a new attempt
                // completes it.
                FaultPoint::SegmentPartial
                | FaultPoint::SegmentSynced
                | FaultPoint::SegmentPublished
                | FaultPoint::ManifestPublished => {
                    assert!(r.is_err(), "{point:?}");
                    assert!(w.purges().is_empty(), "{point:?}");
                    assert_eq!(w.sides_named(NAME).unwrap().len(), 1, "{point:?}");
                    let req = request(&w, false);
                    let report = w.purge(w.generation(), &req).unwrap();
                    assert!(
                        report.remaining.is_empty(),
                        "{point:?}: {:?}",
                        report.remaining
                    );
                    assert!(report.cleanup_error.is_none());
                }
                // Durable, answer lost (`CURRENT`), or cleanup failed: the
                // purge is recorded; older generations are listed as
                // leftovers, cannot be recovered, and go with any collect,
                // even one asked to keep several generations.
                FaultPoint::CurrentPublished | FaultPoint::PurgeCleanup => {
                    if point == FaultPoint::PurgeCleanup {
                        let report = r.unwrap();
                        assert!(
                            report.cleanup_error.is_some(),
                            "a durable purge is not a failure"
                        );
                        assert!(!report.remaining.is_empty(), "no proof without the check");
                    } else {
                        assert!(r.is_err());
                    }
                    assert_eq!(w.purges().len(), 1, "{point:?}");
                    assert!(
                        manifests(&root).contains(&n),
                        "{point:?}: N not yet collected"
                    );
                    assert!(
                        w.leftovers()
                            .unwrap()
                            .iter()
                            .any(|l| l == &format!("manifests/MANIFEST-{n:020}")),
                        "{point:?}"
                    );
                    drop(w);
                    assert!(
                        Base::recover(&root, n).is_err(),
                        "{point:?}: back before a purge"
                    );
                    w = Base::open_writer(&root).unwrap();
                    w.collect(5, true).unwrap();
                    assert_purged(&w, &root);
                }
            }
            assert_purged(&w, &root);
            drop(w);
            let _ = std::fs::remove_dir_all(&root);
        }
    }

    #[test]
    fn the_time_stamp_is_purged_on_request_only() {
        for stamp in [false, true] {
            let root = temp(&format!("stamp-{stamp}"));
            let mut b = base(&root);
            let req = request(&b, stamp);
            let report = b.purge(b.generation(), &req).unwrap();
            assert!(report.remaining.is_empty(), "{:?}", report.remaining);
            assert_eq!(b.purges()[0].drop_timestamp, stamp);
            let t = tags(&b, 0);
            let has = |n: &str| t.iter().any(|(k, _)| k == n);
            assert_eq!(has("UTCDate") || has("UTCTime"), !stamp, "{t:?}");
            assert!(!has("WhiteElo"));
            // The other game keeps its time stamp.
            assert!(tags(&b, 1).iter().any(|(k, _)| k == "UTCTime"));
            // The record bytes no longer hold the time.
            let bytes = b
                .version_bytes(&b.version(VersionId(0)).unwrap().unwrap())
                .unwrap();
            let text = String::from_utf8_lossy(&bytes);
            assert_eq!(text.contains("21:07:33"), !stamp, "{text}");
            assert!(!text.contains(NAME));
            drop_base(b, &root);
        }
    }

    /// Invented. Records 1, 3, 4 and 6 are rejected (illegal move); 4 and
    /// 6 are about someone else.
    fn rejected_corpus() -> Vec<u8> {
        let game = |white: &str, moves: &str| {
            format!(
                "[White \"{white}\"]\n[Black \"Morphy, Paul\"]\n[Result \"1-0\"]\n\n{moves} 1-0\n\n"
            )
        };
        // Larger than the pieces a source is rewritten by.
        let long = "x".repeat(900_000);
        [
            game(NAME, &format!("1. e4 {{{long}}} e5")),
            game(NAME, "1. e4 e5 2. Ke5"),
            game("Kieseritzky", &format!("1. d4 {{{long}}} d5")),
            game("Anonymous", "1. Ke4 {played by Zelinsky, Ana, she says}"),
            game("Zelinskaya, Olga", "1. Ke4"),
            game("Anderssen", &format!("1. c4 {{{long}}} c5")),
            game("Nobody", "1. Ke4"),
        ]
        .concat()
        .into_bytes()
    }

    fn import_partial(b: &mut Base, bytes: &[u8], strict: bool) {
        let mut policy = StorePolicy::default();
        policy.import.strict = strict;
        let meta = SourceMeta {
            origin: "club.pgn".into(),
            ..SourceMeta::default()
        };
        b.import(bytes, meta, &policy).unwrap();
        b.flush().unwrap();
    }

    /// The request of `gpv base purge --name`.
    fn by_name(b: &Base, name: &str) -> PurgeRequest {
        let mut r = request(b, false);
        r.targets = b
            .sides_named(name)
            .unwrap()
            .into_iter()
            .map(|(version, color)| PurgeTarget::Side { version, color })
            .chain(
                b.records_named(name)
                    .unwrap()
                    .into_iter()
                    .map(PurgeTarget::Record),
            )
            .collect();
        r
    }

    /// The decoded text of the only source, as anyone would read it.
    fn source_text(root: &Path, compressed: bool) -> String {
        let files: Vec<PathBuf> = std::fs::read_dir(root.join("sources"))
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        assert_eq!(files.len(), 1, "{files:?}");
        let raw = std::fs::read(&files[0]).unwrap();
        let kind = gpv_core::zst::Compression::detect(&raw);
        assert_eq!(kind != gpv_core::zst::Compression::None, compressed);
        String::from_utf8(gpv_core::zst::decode_all(&raw, kind, u64::MAX).unwrap()).unwrap()
    }

    /// Review 2026-12-10, FON-C3 and FON-C2/ROB-R4: the rejected records
    /// that hold the name are purged with the games; a compressed source
    /// stays compressed; nothing else changes; a restored backup converges.
    #[test]
    fn rejected_records_are_purged_and_sources_rewritten_piece_by_piece() {
        for compressed in [false, true] {
            let root = temp(&format!("rejected-{compressed}"));
            let backup = temp(&format!("rejected-backup-{compressed}"));
            let restored = temp(&format!("rejected-restored-{compressed}"));
            Base::create(&root, [6; 16]).unwrap();
            let mut b = Base::open_writer(&root).unwrap();
            let plain = rejected_corpus();
            let bytes = if compressed {
                gpv_core::zst::compress(&plain, 3)
            } else {
                plain.clone()
            };
            import_partial(&mut b, &bytes, false);
            b.backup(&backup).unwrap();
            let records = b.records_named(NAME).unwrap();
            assert_eq!(records.iter().map(|o| o.0).collect::<Vec<_>>(), [1, 3]);
            let req = by_name(&b, NAME);
            assert_eq!(req.targets.len(), 3);
            let report = b.purge(b.generation(), &req).unwrap();
            assert!(report.cleanup_error.is_none());
            assert!(report.remaining.is_empty(), "{:?}", report.remaining);

            let text = source_text(&root, compressed);
            assert_eq!(text.len(), plain.len());
            assert!(!text.contains(NAME));
            for kept in ["Zelinskaya, Olga", "Anderssen", "Nobody", "Kieseritzky"] {
                assert!(text.contains(kept), "{kept}");
            }
            // The other games are still read at their offsets.
            for (v, name) in [(1, "Kieseritzky"), (2, "Anderssen")] {
                let ver = b.version(VersionId(v)).unwrap().unwrap();
                let pgn = String::from_utf8(b.version_bytes(&ver).unwrap()).unwrap();
                assert!(pgn.starts_with(&format!("[White \"{name}\"]")) && pgn.len() > 900_000);
            }
            let hidden = b.unpublished_by_scan().unwrap();
            assert_eq!((hidden.rejected, hidden.purged), (2, 2));
            assert!(b.records_named(NAME).unwrap().is_empty());
            assert!(b.verify().unwrap().is_empty());

            // FIN25: a backup taken before replays it, to the same bytes.
            Base::restore(&backup, &restored).unwrap();
            let mut r = Base::open_writer(&restored).unwrap();
            let reports = r.replay_purges(b.purges()).unwrap();
            assert!(reports.iter().all(|r| r.remaining.is_empty()));
            assert_eq!(r.purges()[0].sources, b.purges()[0].sources);
            assert!(r.verify().unwrap().is_empty());
            drop_base(r, &restored);
            drop_base(b, &root);
            let _ = std::fs::remove_dir_all(&backup);
        }
    }

    /// A strict import that aborts leaves valid records unpublished: they
    /// are purged too. A published or already purged record is refused.
    #[test]
    fn records_of_an_aborted_import_are_purged() {
        let root = temp("aborted");
        Base::create(&root, [7; 16]).unwrap();
        let mut b = Base::open_writer(&root).unwrap();
        import_partial(&mut b, &rejected_corpus(), true);
        assert_eq!(b.stats().unwrap().versions, 0);
        let req = by_name(&b, NAME);
        assert_eq!(req.targets.len(), 3);
        let report = b.purge(b.generation(), &req).unwrap();
        assert!(report.remaining.is_empty(), "{:?}", report.remaining);
        assert!(!source_text(&root, false).contains(NAME));
        let again = b.purge(b.generation(), &req).unwrap_err().to_string();
        assert!(again.contains("already purged"), "{again}");
        drop_base(b, &root);

        let root = temp("published");
        let mut b = base(&root);
        let mut req = request(&b, false);
        req.targets = vec![PurgeTarget::Record(gpv_core::catalog::ObservationId(0))];
        let refused = b.purge(b.generation(), &req).unwrap_err().to_string();
        assert!(refused.contains("is published as version 0"), "{refused}");
        assert!(b.purges().is_empty());
        drop_base(b, &root);
    }

    /// A name is found as each encoding writes it; a short one only as a
    /// whole value.
    #[test]
    fn names_are_found_as_they_are_written() {
        let root = temp("spelling");
        Base::create(&root, [8; 16]).unwrap();
        let mut b = Base::open_writer(&root).unwrap();
        let mut bytes = Vec::new();
        for white in [
            &b"M\xfcller, Z"[..],
            "M\u{fc}ller, Z".as_bytes(),
            b"Li",
            b"Lisa",
            b"Zelinsky, Anatoly",
        ] {
            bytes.extend(
                [
                    &b"[White \""[..],
                    white,
                    b"\"]\n[Result \"*\"]\n\n1. Ke4 *\n\n",
                ]
                .concat(),
            );
        }
        import_partial(&mut b, &bytes, false);
        let found =
            |n: &str| -> Vec<u64> { b.records_named(n).unwrap().iter().map(|o| o.0).collect() };
        assert_eq!(found("M\u{fc}ller, Z"), [0, 1]);
        assert_eq!(found("Li"), [2]);
        assert_eq!(found("Lisa"), [3]);
        // A longer name that starts alike is someone else's.
        assert!(found(NAME).is_empty());
        assert_eq!(found("Zelinsky, Anatoly"), [4]);
        drop_base(b, &root);
    }

    fn drop_base(b: Base, root: &Path) {
        drop(b);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn purge_journals_written_before_the_time_stamp_option_still_read() {
        let e: gpv_core::store::purge::PurgeEntry = serde_json::from_str(
            r#"{"id":0,"generation":3,"mode":"Anonymize","drop_elo":false,"targets":[],
                "author":"op-1","sources":[],"segments":[],"journal_head":null}"#,
        )
        .unwrap();
        assert!(!e.drop_timestamp);
    }
}
