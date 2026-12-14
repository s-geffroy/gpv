//! S2.5: curation persisted in the durable base (CUR01–CUR05, DSK01),
//! AT39 on a persistent base. The same script runs on the in-memory
//! reference model (`Catalog`) and on the base: same identifiers, same
//! answers, the same journal hash for hash; then the base is reopened,
//! compacted, backed up and restored, and its journal replayed on a fresh
//! base: nothing changes.

#[cfg(test)]
mod at39 {
    use std::collections::BTreeSet;
    use std::path::{Path, PathBuf};

    use gpv_core::catalog::{Catalog, GameId, ImportPolicy, SourceId, SourceMeta, VersionId};
    use gpv_core::curation::{
        Actor, Alias, AliasKind, Color, Entity, LinkId, LinkKind, LinkScope, PlayerId, Uniqueness,
    };
    use gpv_core::meta::ExternalId;
    use gpv_core::position::PositionKey;
    use gpv_core::store::{Base, StoreError, StorePolicy};

    const CORPUS: &[u8] = b"[Event \"Paris\"]\n[Site \"https://lichess.org/abcdefgh\"]\n[White \"Morphy, Paul\"]\n[Black \"Duke Karl / Count Isouard\"]\n[Result \"1-0\"]\n\n1. e4 e5 2. Nf3 d6 3. d4 Bg4 *\n\n\
    [Event \"Paris (copy)\"]\n[White \"Morphy, P.\"]\n[Black \"Allies\"]\n[Result \"1-0\"]\n\n1. e4 e5 2. Nf3 d6 3. d4 Bg4 *\n\n\
    [Event \"London\"]\n[White \"Morphy, Paul\"]\n[Black \"Lowenthal\"]\n[Result \"1-0\"]\n\n1. e4 c5 *\n";

    /// Correction of game 0: other moves, same headers.
    const FIX0: &[u8] = b"[Event \"Paris\"]\n[White \"Morphy, Paul\"]\n[Black \"Duke Karl / Count Isouard\"]\n[Result \"1-0\"]\n\n1. e4 e5 2. Nf3 d6 3. d4 Bg4 4. dxe5 *\n";
    /// Correction of game 1: headers only.
    const FIX1: &[u8] = b"[Event \"Paris (copy)\"]\n[White \"Morphy, Paul\"]\n[Black \"Allies\"]\n[Result \"1-0\"]\n\n1. e4 e5 2. Nf3 d6 3. d4 Bg4 *\n";

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("gpv-cur-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    fn actor() -> Actor {
        Actor {
            author: "op-1".into(),
            reason: "AT39".into(),
        }
    }

    fn meta(origin: &str) -> SourceMeta {
        SourceMeta {
            origin: origin.into(),
            ..SourceMeta::default()
        }
    }

    fn ext(ns: &str, v: &str) -> ExternalId {
        ExternalId {
            namespace: ns.into(),
            value: v.into(),
        }
    }

    /// Runs one operation on both, and checks they agree on success.
    macro_rules! both {
        ($c:expr, $b:expr, $method:ident ( $($arg:expr),* )) => {{
            let gc = $c.generation();
            let gb = $b.generation();
            assert_eq!(gc, gb, "generations before {}", stringify!($method));
            let rc = $c.$method(gc, $($arg),*);
            let rb = $b.$method(gb, $($arg),*);
            assert_eq!(rc.is_ok(), rb.is_ok(), "{}: catalogue {:?} base {:?}", stringify!($method), rc.as_ref().err(), rb.as_ref().err());
            rb.ok()
        }};
    }

    /// Everything the curation answers, as text.
    #[derive(Debug, PartialEq, Eq)]
    struct Answers {
        lines: Vec<String>,
    }

    fn entities(players: &[PlayerId], games: &[GameId]) -> Vec<Entity> {
        let mut v: Vec<Entity> = players.iter().map(|p| Entity::Player(*p)).collect();
        v.extend(games.iter().map(|g| Entity::Game(*g)));
        v.push(Entity::Source(SourceId(0)));
        v
    }

    fn scopes() -> Vec<LinkScope> {
        vec![
            LinkScope::None,
            LinkScope::Kinds(vec![LinkKind::SameEncounter]),
            LinkScope::Kinds(vec![LinkKind::SameEntity]),
            LinkScope::Kinds(vec![
                LinkKind::SameEntity,
                LinkKind::Custom("acme:rivals".into()),
            ]),
        ]
    }

    /// Names searched (DQ04).
    const NAMES: [&str; 4] = ["Paul Morphy", "Morphy, P.", "Морфи, Пол", "Morphy,  Paul"];

    fn alias(name: &str, kind: AliasKind) -> Alias {
        Alias {
            name: name.into(),
            kind,
            source: "Lowenthal, Morphy's games (1860)".into(),
        }
    }

    fn ids() -> Vec<ExternalId> {
        vec![
            ext("fide", "100"),
            ext("twic", "1858-1"),
            ext("scid", "abc"),
            ext("lichess", "abcdefgh"),
        ]
    }

    fn catalogue_answers(
        c: &Catalog,
        games: &[GameId],
        versions: &[VersionId],
        keys: &[PositionKey],
    ) -> Answers {
        let players: Vec<PlayerId> = c.players().collect();
        let mut lines = vec![format!("players {players:?}")];
        for e in entities(&players, games) {
            lines.push(format!("ext {e:?} {:?}", c.external_ids(e)));
            let links: Vec<_> = c.links_of(e).into_iter().cloned().collect();
            lines.push(format!("links {e:?} {links:?}"));
        }
        for id in ids() {
            lines.push(format!("find {id:?} {:?}", c.find_external(&id)));
        }
        for p in &players {
            lines.push(format!("aliases {p:?} {:?}", c.aliases(*p)));
        }
        for n in NAMES {
            lines.push(format!("named {n} {:?}", c.players_named(n)));
        }
        for l in 0..8 {
            lines.push(format!("link {l} {:?}", c.link(LinkId(l)).cloned()));
        }
        for s in scopes() {
            for g in games {
                lines.push(format!("linked {g:?} {s:?} {:?}", c.linked_games(*g, &s)));
            }
            for p in &players {
                lines.push(format!("pv {p:?} {s:?} {:?}", c.player_versions(*p, &s)));
            }
        }
        for v in versions {
            for color in [Color::White, Color::Black] {
                lines.push(format!(
                    "attr {v:?} {color:?} {:?}",
                    c.attribution(*v, color, 0)
                ));
            }
        }
        let active: BTreeSet<(GameId, VersionId)> =
            c.active_versions().map(|v| (v.game, v.id)).collect();
        lines.push(format!("active {active:?}"));
        for k in keys {
            let mut occ = BTreeSet::new();
            for v in c.active_versions() {
                if let Some(t) = c.trajectory(v.trajectory) {
                    for (ply, p) in t.positions.iter().enumerate() {
                        if p == k {
                            occ.insert((v.id, ply));
                        }
                    }
                }
            }
            lines.push(format!("occ {} {occ:?}", k.fen_fields()));
        }
        Answers { lines }
    }

    fn base_answers(
        b: &Base,
        games: &[GameId],
        versions: &[VersionId],
        keys: &[PositionKey],
    ) -> Result<Answers, StoreError> {
        let players = b.players()?;
        let mut lines = vec![format!("players {players:?}")];
        for e in entities(&players, games) {
            lines.push(format!("ext {e:?} {:?}", b.external_ids(e)?));
            lines.push(format!("links {e:?} {:?}", b.links_of(e)?));
        }
        for id in ids() {
            lines.push(format!("find {id:?} {:?}", b.find_external(&id)?));
        }
        for p in &players {
            lines.push(format!("aliases {p:?} {:?}", b.aliases(*p)?));
        }
        for n in NAMES {
            lines.push(format!("named {n} {:?}", b.players_named(n)?));
        }
        for l in 0..8 {
            lines.push(format!("link {l} {:?}", b.link(LinkId(l))?));
        }
        for s in scopes() {
            for g in games {
                lines.push(format!("linked {g:?} {s:?} {:?}", b.linked_games(*g, &s)?));
            }
            for p in &players {
                lines.push(format!("pv {p:?} {s:?} {:?}", b.player_versions(*p, &s)?));
            }
        }
        for v in versions {
            for color in [Color::White, Color::Black] {
                lines.push(format!(
                    "attr {v:?} {color:?} {:?}",
                    b.attribution(*v, color, 0)?
                ));
            }
        }
        let mut active = BTreeSet::new();
        for g in games {
            if let Some(v) = b.active_version(*g)? {
                active.insert((*g, v));
            }
        }
        lines.push(format!("active {active:?}"));
        for k in keys {
            let occ: BTreeSet<(VersionId, usize)> = b
                .occurrences(k)?
                .into_iter()
                .map(|o| (o.version, usize::from(o.ply)))
                .collect();
            lines.push(format!("occ {} {occ:?}", k.fen_fields()));
        }
        Ok(Answers { lines })
    }

    fn all_keys(c: &Catalog) -> Vec<PositionKey> {
        let mut keys = BTreeSet::new();
        let mut t = 0;
        while let Some(tr) = c.trajectory(gpv_core::catalog::TrajectoryId(t)) {
            keys.extend(tr.positions.iter().copied());
            t = t.saturating_add(1);
        }
        keys.into_iter().collect()
    }

    struct Run {
        catalog: Catalog,
        games: Vec<GameId>,
        versions: Vec<VersionId>,
    }

    /// The AT39 script, on both.
    fn script(root: &Path) -> (Run, Base) {
        let policy = ImportPolicy::default();
        let mut c = Catalog::new([1; 16]);
        c.import(CORPUS, meta("corpus.pgn"), &policy).unwrap();
        Base::create(root, [1; 16]).unwrap();
        let mut b = Base::open_writer(root).unwrap();
        b.import(CORPUS, meta("corpus.pgn"), &StorePolicy::default())
            .unwrap();
        b.flush().unwrap();
        let games: Vec<GameId> = c.active_versions().map(|v| v.game).collect();
        let mut versions: Vec<VersionId> = c.active_versions().map(|v| v.id).collect();
        let (g0, g1, g2) = (games[0], games[1], games[2]);
        let (v0, v1, v2) = (versions[0], versions[1], versions[2]);
        let a = actor();

        // CUR01, CUR02: entities, external identifiers and their policy.
        let p0 = both!(c, b, create_player(&a)).unwrap();
        let p1 = both!(c, b, create_player(&a)).unwrap();
        let p2 = both!(c, b, create_player(&a)).unwrap();
        both!(c, b, create_event(&a)).unwrap();
        assert!(
            both!(
                c,
                b,
                add_external_id(Entity::Player(p0), ext("fide", "100"), &a)
            )
            .unwrap()
            .is_empty()
        );
        assert_eq!(
            both!(
                c,
                b,
                add_external_id(Entity::Player(p1), ext("fide", "100"), &a)
            )
            .unwrap(),
            vec![Entity::Player(p0)]
        );
        both!(
            c,
            b,
            add_external_id(Entity::Player(p1), ext("fide", "100"), &a)
        );
        both!(
            c,
            b,
            remove_external_id(Entity::Player(p1), &ext("fide", "100"), &a)
        )
        .unwrap();
        both!(c, b, set_namespace_policy("fide", Uniqueness::Refuse, &a)).unwrap();
        assert!(
            both!(
                c,
                b,
                add_external_id(Entity::Player(p1), ext("fide", "100"), &a)
            )
            .is_none()
        );
        both!(
            c,
            b,
            add_external_id(Entity::Game(g0), ext("twic", "1858-1"), &a)
        )
        .unwrap();
        both!(
            c,
            b,
            add_external_id(Entity::Source(SourceId(0)), ext("scid", "abc"), &a)
        )
        .unwrap();
        both!(
            c,
            b,
            add_external_id(Entity::Player(PlayerId(99)), ext("x", "y"), &a)
        );

        // Links, reversible and typed; invalid ones refused by both.
        let same = both!(
            c,
            b,
            add_link(
                LinkKind::SameEncounter,
                Entity::Game(g1),
                Entity::Game(g0),
                Some(90),
                "twic 1858",
                &a
            )
        )
        .unwrap();
        both!(
            c,
            b,
            add_link(
                LinkKind::SameEntity,
                Entity::Player(p0),
                Entity::Player(p1),
                None,
                "fide",
                &a
            )
        )
        .unwrap();
        both!(
            c,
            b,
            add_link(
                LinkKind::Custom("acme:rivals".into()),
                Entity::Player(p0),
                Entity::Player(p2),
                Some(40),
                "",
                &a
            )
        )
        .unwrap();
        assert!(
            both!(
                c,
                b,
                add_link(
                    LinkKind::SameEntity,
                    Entity::Game(g0),
                    Entity::Game(g1),
                    None,
                    "",
                    &a
                )
            )
            .is_none()
        );
        assert!(
            both!(
                c,
                b,
                add_link(
                    LinkKind::DuplicateOf,
                    Entity::Game(g0),
                    Entity::Game(g0),
                    None,
                    "",
                    &a
                )
            )
            .is_none()
        );
        assert!(
            both!(
                c,
                b,
                add_link(
                    LinkKind::Custom("nons".into()),
                    Entity::Game(g0),
                    Entity::Game(g1),
                    None,
                    "",
                    &a
                )
            )
            .is_none()
        );
        both!(
            c,
            b,
            add_link(
                LinkKind::DuplicateOf,
                Entity::Game(g2),
                Entity::Game(g0),
                Some(10),
                "guess",
                &a
            )
        )
        .unwrap();
        both!(c, b, remove_link(same, &a)).unwrap();
        assert!(both!(c, b, remove_link(same, &a)).is_none());

        // DQ04: documented names; homonyms reported, never refused.
        assert!(
            both!(
                c,
                b,
                add_alias(p0, alias("Paul Morphy", AliasKind::Primary), &a)
            )
            .unwrap()
            .is_empty()
        );
        both!(
            c,
            b,
            add_alias(p0, alias("Morphy, P.", AliasKind::Variant), &a)
        )
        .unwrap();
        assert!(
            both!(
                c,
                b,
                add_alias(p0, alias("Morphy,   P.", AliasKind::Variant), &a)
            )
            .is_none(),
            "same name after normalisation"
        );
        assert!(
            both!(
                c,
                b,
                add_alias(p0, alias("Morphy, Paul", AliasKind::Primary), &a)
            )
            .is_none(),
            "a second primary name"
        );
        assert_eq!(
            both!(
                c,
                b,
                add_alias(p2, alias("Paul  Morphy", AliasKind::Variant), &a)
            )
            .unwrap(),
            vec![p0],
            "homonym reported"
        );
        both!(
            c,
            b,
            add_alias(p1, alias("Морфи, Пол", AliasKind::Transliteration), &a)
        )
        .unwrap();
        both!(c, b, remove_alias(p2, "Paul Morphy", &a)).unwrap();
        assert!(both!(c, b, remove_alias(p2, "Paul Morphy", &a)).is_none());
        assert!(
            both!(
                c,
                b,
                add_alias(PlayerId(99), alias("X", AliasKind::Other), &a)
            )
            .is_none()
        );
        assert!(both!(c, b, add_alias(p1, alias("  ", AliasKind::Other), &a)).is_none());

        // Attributions: homonyms separated, re-attributed, detached.
        both!(c, b, attribute_mention(v0, Color::White, 0, p0, &a)).unwrap();
        both!(c, b, attribute_mention(v2, Color::White, 0, p0, &a)).unwrap();
        both!(c, b, attribute_mention(v1, Color::White, 0, p1, &a)).unwrap();
        both!(c, b, attribute_mention(v2, Color::White, 0, p2, &a)).unwrap();
        both!(c, b, detach_mention(v1, Color::White, 0, &a)).unwrap();
        assert!(both!(c, b, detach_mention(v1, Color::White, 0, &a)).is_none());
        assert!(both!(c, b, attribute_mention(v0, Color::White, 5, p0, &a)).is_none());

        // CUR03, CUR04: corrections, activation, withdrawal.
        let policy = ImportPolicy::default();
        let f0 = both!(
            c,
            b,
            import_correction(g0, v0, FIX0, meta("fix0.pgn"), &policy, false, &a)
        )
        .unwrap();
        both!(c, b, activate_version(g0, f0, &a)).unwrap();
        assert!(both!(c, b, activate_version(g0, f0, &a)).is_none());
        assert!(both!(c, b, activate_version(g1, f0, &a)).is_none());
        let f1 = both!(
            c,
            b,
            import_correction(g1, v1, FIX1, meta("fix1.pgn"), &policy, true, &a)
        )
        .unwrap();
        assert!(
            both!(
                c,
                b,
                import_correction(g1, v0, FIX1, meta("fix1b.pgn"), &policy, true, &a)
            )
            .is_none()
        );
        both!(c, b, retire_game(g2, &a)).unwrap();
        assert!(both!(c, b, retire_game(g2, &a)).is_none());
        both!(c, b, activate_version(g0, v0, &a)).unwrap();
        versions.extend([f0, f1]);

        // A stale write is refused by both; nothing journalled.
        let before = (
            c.curation_journal().len(),
            b.curation_journal().unwrap().len(),
        );
        let stale = b.generation().saturating_sub(1);
        assert!(matches!(
            b.create_player(stale, &a),
            Err(StoreError::Stale { .. })
        ));
        assert!(c.create_player(stale, &a).is_err());
        assert_eq!(
            before,
            (
                c.curation_journal().len(),
                b.curation_journal().unwrap().len()
            )
        );
        (
            Run {
                catalog: c,
                games,
                versions,
            },
            b,
        )
    }

    #[test]
    fn at39_on_a_persistent_base_matches_the_reference_model() {
        let work = temp("at39");
        std::fs::create_dir_all(&work).unwrap();
        let root = work.join("base");
        let (run, mut base) = script(&root);
        let keys = all_keys(&run.catalog);
        let expected = catalogue_answers(&run.catalog, &run.games, &run.versions, &keys);
        let check = |b: &Base, when: &str| {
            let got = base_answers(b, &run.games, &run.versions, &keys).unwrap();
            for (e, g) in expected.lines.iter().zip(&got.lines) {
                assert_eq!(e, g, "{when}");
            }
            assert_eq!(expected.lines.len(), got.lines.len(), "{when}");
            // The journal is the same, hash for hash (CUR05).
            assert_eq!(
                b.curation_journal().unwrap(),
                run.catalog.curation_journal(),
                "{when}"
            );
        };
        check(&base, "live");
        // DSK01: each operation published one small head segment; none was
        // rewritten.
        let journal = base.curation_journal().unwrap();
        assert_eq!(journal.len(), 30);
        assert!(u64::try_from(journal.len()).unwrap() < base.stats().unwrap().segments);

        // Reopened (nothing replayed), compacted (latest value wins).
        drop(base);
        check(&Base::open(&root).unwrap(), "reopened");
        base = Base::open_writer(&root).unwrap();
        base.compact(Some(&[3, 4, 5, 6, 7])).unwrap();
        check(&base, "partly compacted");
        base.compact(None).unwrap();
        check(&base, "compacted");
        assert_eq!(base.stats().unwrap().segments, 1);

        // Backup and verified restoration.
        base.backup(&work.join("backup")).unwrap();
        Base::restore(&work.join("backup"), &work.join("restored")).unwrap();
        check(&Base::open(&work.join("restored")).unwrap(), "restored");

        // Replayed from the journal on a fresh base with the same import.
        let fresh = work.join("fresh");
        Base::create(&fresh, [1; 16]).unwrap();
        let mut f = Base::open_writer(&fresh).unwrap();
        f.import(CORPUS, meta("corpus.pgn"), &StorePolicy::default())
            .unwrap();
        f.flush().unwrap();
        f.replay_curation(
            &journal,
            |sha| base.source_bytes(sha),
            &ImportPolicy::default(),
        )
        .unwrap();
        check(&f, "replayed");
        // A tampered journal is refused.
        let mut bad = journal.clone();
        bad[3].reason = "changed".into();
        let other = work.join("other");
        Base::create(&other, [1; 16]).unwrap();
        let mut o = Base::open_writer(&other).unwrap();
        assert!(
            o.replay_curation(&bad, |_| None, &ImportPolicy::default())
                .is_err()
        );
        let _ = std::fs::remove_dir_all(&work);
    }

    #[test]
    fn unit_edits_keep_head_segments_bounded() {
        let work = temp("dsk01");
        let root = work.join("base");
        Base::create(&root, [2; 16]).unwrap();
        let mut b = Base::open_writer(&root).unwrap();
        b.import(CORPUS, meta("corpus.pgn"), &StorePolicy::default())
            .unwrap();
        b.flush().unwrap();
        b.set_head_limit(8);
        let a = actor();
        let p = b.create_player(b.generation(), &a).unwrap();
        let v = VersionId(0);
        let mut seen_max = 0;
        for i in 0..101_u32 {
            if i.is_multiple_of(2) {
                b.attribute_mention(b.generation(), v, Color::White, 0, p, &a)
                    .unwrap();
            } else {
                b.detach_mention(b.generation(), v, Color::White, 0, &a)
                    .unwrap();
            }
            assert!(b.housekeeping_error().is_none());
            seen_max = seen_max.max(b.segment_sizes().len());
        }
        // Bounded: never more than the limit plus the segment just written.
        assert!(seen_max <= 9, "{seen_max} segments");
        assert!(!b.compactions().is_empty());
        // 101 edits: the last one attributes.
        assert_eq!(b.attribution(v, Color::White, 0).unwrap(), Some(p));
        assert_eq!(
            b.player_versions(p, &LinkScope::None).unwrap(),
            BTreeSet::from([v])
        );
        assert_eq!(b.curation_journal().unwrap().len(), 102);
        drop(b);
        let r = Base::open(&root).unwrap();
        assert_eq!(r.attribution(v, Color::White, 0).unwrap(), Some(p));
        assert!(r.verify().unwrap().is_empty());
        let _ = std::fs::remove_dir_all(&work);
    }

    /// Expected values written by hand, independent of the reference model
    /// (a fault shared by the model and the base would pass AT39).
    fn key(fen: &str) -> PositionKey {
        let board = gpv_core::fen::import_classical(fen).unwrap().board;
        PositionKey::new(&board, gpv_core::position::RuleFamily::Classical)
    }

    fn occ(b: &Base, fen: &str) -> BTreeSet<(u64, u16)> {
        b.occurrences(&key(fen))
            .unwrap()
            .into_iter()
            .map(|o| (o.version.0, o.ply))
            .collect()
    }

    const AFTER_C5: &str = "rnbqkbnr/pp1ppppp/8/2p5/4P3/8/PPPP1PPP/RNBQKBNR w KQkq - 0 2";
    const AFTER_BG4: &str = "rn1qkbnr/ppp2ppp/3p4/4p3/3PP1b1/5N2/PPP2PPP/RNBQKB1R w KQkq - 1 4";
    const AFTER_DXE5: &str = "rn1qkbnr/ppp2ppp/3p4/4P3/4P1b1/5N2/PPP2PPP/RNBQKB1R b KQkq - 0 4";

    fn hand_checks(b: &Base, when: &str) {
        let (g0, g2) = (GameId(0), GameId(2));
        let (v0, v1, v2, f0) = (VersionId(0), VersionId(1), VersionId(2), VersionId(3));
        let (p0, p1, p2) = (PlayerId(0), PlayerId(1), PlayerId(2));
        // Homonyms: the two "Morphy, Paul" mentions belong to two entities.
        assert_eq!(
            b.player_versions(p0, &LinkScope::None).unwrap(),
            BTreeSet::from([v0]),
            "{when}"
        );
        assert_eq!(
            b.player_versions(p2, &LinkScope::None).unwrap(),
            BTreeSet::from([v2]),
            "{when}"
        );
        // SameEntity widens only when asked.
        let same = LinkScope::Kinds(vec![LinkKind::SameEntity]);
        assert_eq!(
            b.player_versions(p0, &same).unwrap(),
            BTreeSet::from([v0, v1]),
            "{when}"
        );
        assert_eq!(
            b.attribution(v1, Color::White, 0).unwrap(),
            Some(p1),
            "{when}"
        );
        // Refuse policy: the identifier stays with p0 only.
        assert_eq!(
            b.find_external(&ext("fide", "100")).unwrap(),
            vec![Entity::Player(p0)],
            "{when}"
        );
        // The active version of g0 is the correction, which has no Site:
        // its Lichess identifier is no longer found (header index follows
        // the active version).
        assert_eq!(b.active_version(g0).unwrap(), Some(f0), "{when}");
        assert!(
            b.find_external(&ext("lichess", "abcdefgh"))
                .unwrap()
                .is_empty(),
            "{when}"
        );
        // Positions: only active versions.
        assert_eq!(
            occ(b, AFTER_BG4),
            BTreeSet::from([(1, 6), (3, 6)]),
            "{when}"
        );
        assert_eq!(occ(b, AFTER_DXE5), BTreeSet::from([(3, 7)]), "{when}");
        // g2 withdrawn then reactivated.
        assert_eq!(b.active_version(g2).unwrap(), Some(v2), "{when}");
        assert_eq!(occ(b, AFTER_C5), BTreeSet::from([(2, 2)]), "{when}");
    }

    #[test]
    fn expected_values_written_by_hand() {
        let work = temp("hand");
        let root = work.join("base");
        Base::create(&root, [3; 16]).unwrap();
        let mut b = Base::open_writer(&root).unwrap();
        b.import(CORPUS, meta("corpus.pgn"), &StorePolicy::default())
            .unwrap();
        b.flush().unwrap();
        let a = actor();
        let (g0, g2) = (GameId(0), GameId(2));
        let (v0, v1, v2) = (VersionId(0), VersionId(1), VersionId(2));
        let p0 = b.create_player(b.generation(), &a).unwrap();
        let p1 = b.create_player(b.generation(), &a).unwrap();
        let p2 = b.create_player(b.generation(), &a).unwrap();
        assert_eq!((p0, p1, p2), (PlayerId(0), PlayerId(1), PlayerId(2)));
        // Before anything: the header identifier finds g0.
        assert_eq!(
            b.find_external(&ext("lichess", "abcdefgh")).unwrap(),
            vec![Entity::Game(g0)]
        );
        assert_eq!(occ(&b, AFTER_BG4), BTreeSet::from([(0, 6), (1, 6)]));
        assert_eq!(occ(&b, AFTER_C5), BTreeSet::from([(2, 2)]));
        b.set_namespace_policy(b.generation(), "fide", Uniqueness::Refuse, &a)
            .unwrap();
        b.add_external_id(b.generation(), Entity::Player(p0), ext("fide", "100"), &a)
            .unwrap();
        let g = b.generation();
        match b.add_external_id(g, Entity::Player(p1), ext("fide", "100"), &a) {
            Err(StoreError::Conflict(_)) => {}
            other => panic!("expected a conflict, got {other:?}"),
        }
        assert_eq!(b.generation(), g, "a refused operation publishes nothing");
        b.attribute_mention(b.generation(), v0, Color::White, 0, p0, &a)
            .unwrap();
        b.attribute_mention(b.generation(), v2, Color::White, 0, p2, &a)
            .unwrap();
        b.attribute_mention(b.generation(), v1, Color::White, 0, p1, &a)
            .unwrap();
        b.add_link(
            b.generation(),
            LinkKind::SameEntity,
            Entity::Player(p0),
            Entity::Player(p1),
            None,
            "",
            &a,
        )
        .unwrap();
        // Correction not activated: invisible to searches, original kept.
        let f0 = b
            .import_correction(
                b.generation(),
                g0,
                v0,
                FIX0,
                meta("fix0.pgn"),
                &ImportPolicy::default(),
                false,
                &a,
            )
            .unwrap();
        assert_eq!(f0, VersionId(3));
        assert!(occ(&b, AFTER_DXE5).is_empty());
        assert_eq!(b.active_version(g0).unwrap(), Some(v0));
        b.activate_version(b.generation(), g0, f0, &a).unwrap();
        // Withdrawal hides g2; reactivation shows it again.
        b.retire_game(b.generation(), g2, &a).unwrap();
        assert!(occ(&b, AFTER_C5).is_empty());
        assert_eq!(b.active_version(g2).unwrap(), None);
        b.activate_version(b.generation(), g2, v2, &a).unwrap();
        // Stale write: refused with both generations, nothing journalled.
        let n = b.curation_journal().unwrap().len();
        let current = b.generation();
        match b.create_player(current - 1, &a) {
            Err(StoreError::Stale {
                expected,
                current: c,
            }) => {
                assert_eq!((expected, c), (current - 1, current));
            }
            other => panic!("expected stale, got {other:?}"),
        }
        assert_eq!(b.curation_journal().unwrap().len(), n);
        hand_checks(&b, "live");
        b.compact(None).unwrap();
        hand_checks(&b, "compacted");
        b.backup(&work.join("backup")).unwrap();
        drop(b);
        Base::restore(&work.join("backup"), &work.join("restored")).unwrap();
        hand_checks(&Base::open(&work.join("restored")).unwrap(), "restored");
        let _ = std::fs::remove_dir_all(&work);
    }

    /// DQ04: what a name designates, ambiguity exposed; CH07: the curated
    /// view of a game (active version, entity names, links applied).
    #[test]
    fn name_report_and_curated_view() {
        use gpv_core::pgn::game::{ParseOptions, parse_record};
        let root = temp("view");
        let (run, mut b) = script(&root);
        let (g0, g1, g2) = (run.games[0], run.games[1], run.games[2]);
        let (p0, p1, p2) = (PlayerId(0), PlayerId(1), PlayerId(2));
        let ver_before = {
            let f1 = b.active_version(g1).unwrap().unwrap();
            b.version_bytes(&b.version(f1).unwrap().unwrap()).unwrap()
        };
        let a = actor();

        // "Morphy, Paul": documented by nobody now (p0's primary is "Paul
        // Morphy"), written on several sides, attributed to p0 and p2.
        let r = b.name_report("Morphy,  Paul").unwrap();
        assert_eq!(r.normalized, "Morphy, Paul");
        assert!(r.documented.is_empty());
        assert!(r.ambiguous, "{r:?}");
        assert_eq!(r.candidates, vec![p0, p2]);
        assert!(r.unattributed >= 1);
        assert!(r.sides.iter().all(|s| s.raw == "Morphy, Paul"));
        let r = b.name_report("Paul Morphy").unwrap();
        assert_eq!((r.documented.clone(), r.ambiguous), (vec![p0], false));
        assert!(r.sides.is_empty());

        // The active version of g1 is the correction f1; its White mention
        // is attributed to p1, which has no primary name but is the same
        // entity as p0.
        let f1 = b.active_version(g1).unwrap().unwrap();
        b.attribute_mention(b.generation(), f1, Color::White, 0, p1, &a)
            .unwrap();
        let text = |b: &Base, g, scope: &LinkScope| {
            String::from_utf8(b.export_curated(g, true, scope).unwrap().unwrap()).unwrap()
        };
        let plain = text(&b, g1, &LinkScope::None);
        assert!(plain.contains("[White \"Morphy, Paul\"]"), "{plain}");
        assert!(
            plain.contains(&format!("[GpvVersion \"{}\"]", f1.0)),
            "{plain}"
        );
        assert!(plain.contains("[GpvWhitePlayers \"1\"]"), "{plain}");
        let linked = text(
            &b,
            g1,
            &LinkScope::Kinds(vec![LinkKind::SameEntity, LinkKind::DuplicateOf]),
        );
        assert!(linked.contains("[White \"Paul Morphy\"]"), "{linked}");
        // Seven-tag roster first, in order; read back with the same moves.
        let tags: Vec<&str> = linked.lines().take(7).collect();
        assert!(tags[0].starts_with("[Event ") && tags[6].starts_with("[Result "));
        let ver = b.version(f1).unwrap().unwrap();
        let src = parse_record(&b.version_bytes(&ver).unwrap(), &ParseOptions::default()).unwrap();
        let back = parse_record(linked.as_bytes(), &ParseOptions::default()).unwrap();
        assert_eq!(back.moves, src.moves);
        // Game links: g2 is a duplicate of g0.
        let g0_view = text(&b, g0, &LinkScope::Kinds(vec![LinkKind::DuplicateOf]));
        assert!(
            g0_view.contains(&format!("[GpvLinkedGames \"{}\"]", g2.0)),
            "{g0_view}"
        );
        assert!(!text(&b, g0, &LinkScope::None).contains("GpvLinkedGames"));
        // The source bytes never change.
        assert_eq!(b.version_bytes(&ver).unwrap(), ver_before);
        // A withdrawn game has no view.
        // g2 was withdrawn by the script.
        assert!(
            b.export_curated(g2, false, &LinkScope::None)
                .unwrap()
                .is_none()
        );
        assert!(
            b.export_curated(GameId(99), false, &LinkScope::None)
                .is_err()
        );
        drop(b);
        let _ = std::fs::remove_dir_all(&root);
    }
}
