//! S2.6a: physical purge of personal data (FIN24, FIN25), recipe AT42,
//! on a controlled fixture only (never a real corpus nor a backup of one).
//!
//! A person ("Zelinsky, Ana", invented) is pseudonymised in every game,
//! with her FIDE identifier, her player entity's identifiers and the free
//! text that names her; then a whole game is purged. Afterwards: the
//! purged bytes exist in no managed file, every other identifier and
//! answer is unchanged, the offsets of the other records still hold, the
//! curation journal's chain verifies, the former source bytes are refused,
//! and a backup taken before the purge, once restored, replays the purges
//! and converges to the same bytes.

#[cfg(test)]
mod at42 {
    use std::path::{Path, PathBuf};

    use gpv_core::catalog::{GameId, SourceId, SourceMeta, VersionId};
    use gpv_core::curation::{Actor, Alias, AliasKind, Color, Entity, LinkKind, PlayerId};
    use gpv_core::meta::ExternalId;
    use gpv_core::position::PositionKey;
    use gpv_core::store::columns;
    use gpv_core::store::purge::{PurgeMode, PurgeRequest, PurgeTarget};
    use gpv_core::store::{Base, StoreError, StorePolicy};

    const NAME: &str = "Zelinsky, Ana";
    const FIDE: &str = "4100018";
    const SECRET: &str = "Secret, Bob";
    /// A documented name of hers (DQ04), purged with her entity.
    const MAIDEN: &str = "Zelinska, Anna";

    /// v0: Ana (White) – Morphy; v1: Morphy – Ana (Black); v2: same moves
    /// as v0, other players; v3: Bob's game, purged whole.
    const CORPUS: &[u8] = b"[Event \"Club\"]\n[White \"Zelinsky, Ana\"]\n[Black \"Morphy, Paul\"]\n[Result \"1-0\"]\n[WhiteElo \"2210\"]\n[WhiteFideId \"4100018\"]\n\n1. e4 e5 2. Nf3 Nc6 {Zelinsky, Ana thinks} 1-0\n\n\
    [Event \"Club\"]\n[White \"Morphy, Paul\"]\n[Black \"Zelinsky, Ana\"]\n[Result \"0-1\"]\n[BlackFideId \"4100018\"]\n\n1. d4 d5 2. c4 e6 3. Nc3 Nf6 0-1\n\n\
    [Event \"Open\"]\n[White \"Kieseritzky\"]\n[Black \"Anderssen\"]\n[Result \"*\"]\n\n1. e4 e5 2. Nf3 Nc6 *\n\n\
    [Event \"Private\"]\n[White \"Secret, Bob\"]\n[Black \"Morphy, Paul\"]\n[Result \"1/2-1/2\"]\n\n1. c4 c5 2. g3 g6 1/2-1/2\n";

    const AFTER_NC6: &str = "r1bqkbnr/pppp1ppp/2n5/4p3/4P3/5N2/PPPP1PPP/RNBQKB1R w KQkq - 2 3";
    const AFTER_G6: &str = "rnbqkbnr/pp1ppp1p/6p1/2p5/2P5/6P1/PP1PPP1P/RNBQKBNR w KQkq - 0 3";

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("gpv-purge-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    fn actor(reason: &str) -> Actor {
        Actor {
            author: "op-1".into(),
            reason: reason.into(),
        }
    }

    fn fide() -> ExternalId {
        ExternalId {
            namespace: "fide".into(),
            value: FIDE.into(),
        }
    }

    fn key(fen: &str) -> PositionKey {
        let f = gpv_core::fen::import_classical(fen).unwrap();
        PositionKey::new(&f.board, gpv_core::position::RuleFamily::Classical)
    }

    fn occ(b: &Base, fen: &str) -> Vec<(u64, u16)> {
        b.occurrences(&key(fen))
            .unwrap()
            .iter()
            .map(|o| (o.version.0, o.ply))
            .collect()
    }

    /// Every file under `root`, raw bytes (sources are stored plain here).
    fn files(root: &Path) -> Vec<(PathBuf, Vec<u8>)> {
        let mut out = Vec::new();
        let mut stack = vec![root.to_path_buf()];
        while let Some(d) = stack.pop() {
            for e in std::fs::read_dir(&d).unwrap() {
                let p = e.unwrap().path();
                if p.is_dir() {
                    stack.push(p);
                } else if p.file_name().is_some_and(|n| n == "LOCK") {
                    // Empty, and locked by the open writer: Windows
                    // refuses to read it.
                } else {
                    out.push((p.clone(), std::fs::read(&p).unwrap()));
                }
            }
        }
        out
    }

    fn ver(b: &Base, i: u64) -> gpv_core::store::StoredVersion {
        b.version(VersionId(i)).unwrap().unwrap()
    }

    fn holds(hay: &[u8], needle: &str) -> bool {
        hay.windows(needle.len()).any(|w| w == needle.as_bytes())
    }

    /// What the base answers, independently of the engine's own check.
    fn answers(b: &Base) -> Vec<String> {
        let mut out = Vec::new();
        for v in 0..4 {
            match b.version(VersionId(v)).unwrap() {
                Some(ver) => {
                    let bytes = b.version_bytes(&ver).unwrap();
                    out.push(format!(
                        "v{v} g{} t{} {:?} {}",
                        ver.game.0,
                        ver.trajectory.0,
                        ver.tags
                            .iter()
                            .map(|t| format!("{}={}", t.name, t.value))
                            .collect::<Vec<_>>(),
                        String::from_utf8_lossy(&bytes)
                    ));
                }
                None => out.push(format!("v{v} none")),
            }
        }
        out.push(format!("{:?} {:?}", occ(b, AFTER_NC6), occ(b, AFTER_G6)));
        out.push(format!("{:?}", b.find_external(&fide()).unwrap()));
        out.push(format!("{:?}", b.aliases(PlayerId(0)).unwrap()));
        out.push(format!("{:?}", b.players_named(MAIDEN).unwrap()));
        out.push(format!(
            "{:?}",
            b.links_of(Entity::Game(GameId(1))).unwrap()
        ));
        let j = b.curation_journal().unwrap();
        out.push(format!(
            "journal {} {:?}",
            j.len(),
            j.last().map(|e| &e.hash)
        ));
        out
    }

    #[test]
    fn purge_erases_physically_and_keeps_everything_else() {
        let root = temp("base");
        let saved = temp("backup");
        let restored = temp("restored");
        Base::create(&root, [7; 16]).unwrap();
        let mut b = Base::open_writer(&root).unwrap();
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
        let (g0, g1, g3) = (ver(&b, 0).game, ver(&b, 1).game, ver(&b, 3).game);
        assert_eq!(
            ver(&b, 0).trajectory,
            ver(&b, 2).trajectory,
            "shared trajectory"
        );

        // Curation that names her: entity, identifier, attribution, link.
        let p = b
            .create_player(b.generation(), &actor("new player"))
            .unwrap();
        let p2 = b
            .create_player(b.generation(), &actor("other record"))
            .unwrap();
        b.add_external_id(
            b.generation(),
            Entity::Player(p),
            fide(),
            &actor("request by Zelinsky, Ana"),
        )
        .unwrap();
        for (name, kind) in [(NAME, AliasKind::Primary), (MAIDEN, AliasKind::Former)] {
            b.add_alias(
                b.generation(),
                p,
                Alias {
                    name: name.into(),
                    kind,
                    source: format!("civil register of {MAIDEN}"),
                },
                &actor("documented"),
            )
            .unwrap();
        }
        b.attribute_mention(
            b.generation(),
            VersionId(0),
            Color::White,
            0,
            p,
            &actor("seen"),
        )
        .unwrap();
        b.add_link(
            b.generation(),
            LinkKind::SameEncounter,
            Entity::Game(g3),
            Entity::Game(g1),
            Some(10),
            "note by Secret, Bob",
            &actor("link"),
        )
        .unwrap();
        b.add_link(
            b.generation(),
            LinkKind::SameEntity,
            Entity::Player(p),
            Entity::Player(p2),
            None,
            "Zelinsky, Ana told us",
            &actor("link 2"),
        )
        .unwrap();
        let before = answers(&b);
        assert!(before.iter().any(|l| l.contains(NAME)));
        assert!(before.iter().any(|l| l.contains(MAIDEN)));
        assert_eq!(b.players_named("Zelinska,   Anna").unwrap(), vec![p]);
        assert_eq!(occ(&b, AFTER_NC6), vec![(0, 4), (2, 4)]);
        assert_eq!(occ(&b, AFTER_G6), vec![(3, 4)]);
        let v2_bytes = b.version_bytes(&ver(&b, 2)).unwrap();
        let v0_len = b.version_bytes(&ver(&b, 0)).unwrap().len();
        b.backup(&saved).unwrap();

        // Purge 0: the person, pseudonymised, in every game.
        let sides = b.sides_named(NAME).unwrap();
        assert_eq!(
            sides,
            vec![(VersionId(0), Color::White), (VersionId(1), Color::Black)]
        );
        let mut targets: Vec<PurgeTarget> = sides
            .iter()
            .map(|(version, color)| PurgeTarget::Side {
                version: *version,
                color: *color,
            })
            .collect();
        targets.push(PurgeTarget::Player(p));
        let stale = b.purge(
            b.generation().saturating_sub(1),
            &PurgeRequest {
                mode: PurgeMode::Pseudonymize,
                drop_elo: false,
                drop_timestamp: false,
                targets: targets.clone(),
                author: "op-1".into(),
            },
        );
        assert!(matches!(stale, Err(StoreError::Stale { .. })));
        // A file set aside under abandoned/ (review 2026-12-10, ROB-R6)
        // may hold the purged data: the purge removes it.
        let aside = root.join("abandoned").join("segments");
        std::fs::create_dir_all(&aside).unwrap();
        std::fs::write(aside.join("00000000000000000001.gseg.1"), b"old").unwrap();
        let r0 = b
            .purge(
                b.generation(),
                &PurgeRequest {
                    mode: PurgeMode::Pseudonymize,
                    drop_elo: false,
                    drop_timestamp: false,
                    targets,
                    author: "op-1".into(),
                },
            )
            .unwrap();
        assert!(r0.remaining.is_empty(), "{:?}", r0.remaining);
        assert!(!root.join("abandoned").exists(), "set-aside files purged");
        assert_eq!(r0.versions_rewritten, 2);
        assert_eq!(r0.versions_removed, 0);
        assert!(r0.terms_searched >= 2);
        assert!(r0.files_collected > 0);
        assert_eq!(r0.entry.sources.len(), 1);
        assert_eq!(r0.entry.segments.len(), 1);
        assert!(!r0.entry.segments[0].inputs.is_empty());
        assert_eq!(b.purges().last(), Some(&r0.entry), "journalled as reported");
        assert!(r0.entry.journal_head.is_some());

        // Purge 1: Bob's whole game, anonymised.
        let r1 = b
            .purge(
                b.generation(),
                &PurgeRequest {
                    mode: PurgeMode::Anonymize,
                    drop_elo: false,
                    drop_timestamp: false,
                    targets: vec![PurgeTarget::Game(g3)],
                    author: "op-1".into(),
                },
            )
            .unwrap();
        assert!(r1.remaining.is_empty(), "{:?}", r1.remaining);
        assert_eq!((r1.versions_removed, r1.trajectories_removed), (1, 1));
        assert_eq!(r1.postings_removed, 5);

        // Independent check: no file of the base holds the purged strings
        // (sources are plain; segments are read through the base below).
        for (path, bytes) in files(&root) {
            for s in [NAME, SECRET, FIDE, MAIDEN, "1. c4 c5 2. g3 g6"] {
                assert!(!holds(&bytes, s), "{} holds {s}", path.display());
            }
        }
        let after = answers(&b);
        for line in &after {
            for s in [NAME, SECRET, FIDE, MAIDEN] {
                assert!(!line.contains(s), "{line}");
            }
        }
        // Column tables (K20), compressed in the segments: no block keeps
        // a purged text, and every block still lists only live versions.
        assert!(b.has_columns());
        let blocks = b.column_blocks().unwrap();
        assert!(!blocks.is_empty());
        for blk in blocks.iter() {
            assert!(!blk.versions.contains(&3), "purged version 3 in a block");
            for table in std::iter::once(columns::IX_CNAMES).chain(columns::IX_CTAGS) {
                let t = columns::Text::decode(&b.column_value(blk, table).unwrap()).unwrap();
                assert_eq!(t.versions, blk.versions, "{table}");
                for s in [NAME, SECRET, FIDE, MAIDEN] {
                    assert!(!t.dict_values().any(|d| d.contains(s)), "{table} holds {s}");
                }
            }
        }

        // Everything else is unchanged.
        let v0 = ver(&b, 0);
        assert_eq!(v0.game, g0);
        let tags = |ver: &gpv_core::store::StoredVersion, n: &str| {
            ver.tags
                .iter()
                .find(|t| t.name == n)
                .map(|t| t.value.clone())
        };
        assert_eq!(tags(&v0, "White").as_deref(), Some("P0-0"));
        assert_eq!(tags(&ver(&b, 1), "Black").as_deref(), Some("P0-0"));
        assert_eq!(tags(&ver(&b, 1), "White").as_deref(), Some("Morphy, Paul"));
        assert_eq!(tags(&v0, "WhiteElo").as_deref(), Some("2210"));
        assert_eq!(tags(&v0, "WhiteFideId"), None);
        assert_eq!(
            b.version_bytes(&ver(&b, 2)).unwrap(),
            v2_bytes,
            "other offsets hold"
        );
        assert_eq!(b.version_bytes(&v0).unwrap().len(), v0_len, "same length");
        assert_eq!(occ(&b, AFTER_NC6), vec![(0, 4), (2, 4)]);
        assert!(occ(&b, AFTER_G6).is_empty());
        assert!(b.version(VersionId(3)).unwrap().is_none());
        assert!(b.versions_of_game(g3).unwrap().is_empty());
        assert_eq!(
            b.attribution(VersionId(0), Color::White, 0).unwrap(),
            Some(p)
        );
        assert!(b.external_ids(Entity::Player(p)).unwrap().is_empty());
        assert!(b.aliases(p).unwrap().is_empty());
        assert!(b.players_named(MAIDEN).unwrap().is_empty());
        assert!(b.find_external(&fide()).unwrap().is_empty());
        assert!(b.links_of(Entity::Game(g1)).unwrap().is_empty());
        assert_eq!(
            b.links_of(Entity::Player(p2)).unwrap().len(),
            1,
            "link kept"
        );
        assert_eq!(b.curation_journal().unwrap().len(), 8);
        assert_eq!(b.stats().unwrap().versions, 3);
        assert_eq!(b.source(SourceId(0)).unwrap().purged_by, Some(1));
        assert_eq!(b.purges().len(), 2);
        assert!(b.verify().unwrap().is_empty());

        // The former bytes are refused: they would bring the data back.
        let again = b.import(
            CORPUS,
            SourceMeta {
                origin: "club.pgn".into(),
                ..SourceMeta::default()
            },
            &StorePolicy::default(),
        );
        assert!(matches!(again, Err(StoreError::Conflict(_))), "{again:?}");

        // Reopened, then compacted: the same answers.
        let journal = b.purges().to_vec();
        drop(b);
        let mut b = Base::open_writer(&root).unwrap();
        assert_eq!(answers(&b), after);
        b.compact(None).unwrap();
        assert_eq!(answers(&b), after);
        let shas: Vec<[u8; 32]> = b.sources().map(|s| s.sha256).collect();
        drop(b);

        // A backup from before the purge, restored, holds the data until
        // the purges are replayed; then it converges to the same bytes.
        Base::restore(&saved, &restored).unwrap();
        let mut old = Base::open_writer(&restored).unwrap();
        assert!(old.purges().is_empty(), "the restored base predates them");
        assert_eq!(answers(&old), before);
        let replayed = old.replay_purges(&journal).unwrap();
        assert_eq!(replayed.len(), 2);
        assert!(replayed.iter().all(|r| r.remaining.is_empty()));
        assert_eq!(answers(&old), after);
        assert_eq!(old.sources().map(|s| s.sha256).collect::<Vec<_>>(), shas);
        assert!(
            old.replay_purges(&journal).unwrap().is_empty(),
            "idempotent"
        );
        for (path, bytes) in files(&restored) {
            for s in [NAME, SECRET, FIDE, MAIDEN] {
                assert!(!holds(&bytes, s), "{} holds {s}", path.display());
            }
        }
        drop(old);
        for d in [&root, &saved, &restored] {
            let _ = std::fs::remove_dir_all(d);
        }
    }
}
