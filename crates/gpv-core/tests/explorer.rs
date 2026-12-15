//! Unfiltered explorer (EXP01, S3.5): values worked out by hand on a
//! small corpus, and the materialised aggregates brought up to date must
//! equal the computation from I01 after publications, curation and purge.

#[cfg(test)]
mod s35 {
    use std::path::PathBuf;

    use cozy_chess::Board;
    use gpv_core::catalog::{GameId, ImportPolicy, SourceMeta};
    use gpv_core::curation::{Actor, Entity, LinkKind};
    use gpv_core::explorer::{ExploreOptions, Explorer, IX_EXP, Mean};
    use gpv_core::pgn::game::{IllegalMovePolicy, ParseOptions};
    use gpv_core::san::{SanProfile, resolve};
    use gpv_core::store::{Base, StorePolicy};
    use gpv_core::vql::exec::{Options, run};
    use gpv_core::vql::parse;

    /// P = after 1. e4 e5 2. Nf3, black to move.
    /// e0 Nc6 1-0; e1 Nf6 ½; e2 transposes (1. Nf3 e5 2. e4) and plays
    /// Nc6, 0-1, no black rating; e3 ends in P; e4 reaches P twice and
    /// plays Nc6 then Nf6; e5 starts at P (FEN); e6 reaches P only in a
    /// variation.
    const CORPUS: &[u8] = b"[Event \"e0\"]\n[White \"A\"]\n[Black \"B\"]\n[Date \"2010.01.01\"]\n[WhiteElo \"2400\"]\n[BlackElo \"2200\"]\n[Result \"1-0\"]\n\n1. e4 e5 2. Nf3 Nc6 1-0\n\n\
[Event \"e1\"]\n[White \"C\"]\n[Black \"D\"]\n[Date \"2012.05.05\"]\n[WhiteElo \"2500\"]\n[BlackElo \"2500\"]\n[Result \"1/2-1/2\"]\n\n1. e4 e5 2. Nf3 Nf6 1/2-1/2\n\n\
[Event \"e2\"]\n[White \"A\"]\n[Black \"B\"]\n[Date \"2015.??.??\"]\n[WhiteElo \"2600\"]\n[Result \"0-1\"]\n\n1. Nf3 e5 2. e4 Nc6 0-1\n\n\
[Event \"e3\"]\n[White \"E\"]\n[Black \"F\"]\n[Result \"*\"]\n\n1. e4 e5 2. Nf3 *\n\n\
[Event \"e4\"]\n[White \"G\"]\n[Black \"H\"]\n[Date \"2020.02.02\"]\n[WhiteElo \"2300\"]\n[BlackElo \"2300\"]\n[Result \"1-0\"]\n\n1. e4 e5 2. Nf3 Nc6 3. Ng1 Nb8 4. Nf3 Nf6 1-0\n\n\
[Event \"e5\"]\n[White \"I\"]\n[Black \"J\"]\n[SetUp \"1\"]\n[FEN \"rnbqkbnr/pppp1ppp/8/4p3/4P3/5N2/PPPP1PPP/RNBQKB1R b KQkq - 1 2\"]\n[Result \"1-0\"]\n\n2... Nc6 1-0\n\n\
[Event \"e6\"]\n[White \"K\"]\n[Black \"L\"]\n[Result \"*\"]\n\n1. d4 (1. e4 e5 2. Nf3 Nc6) 1... d5 *\n";

    const LATER: &[u8] = b"[Event \"e7\"]\n[White \"M\"]\n[Black \"N\"]\n[Date \"2021.01.01\"]\n[WhiteElo \"2000\"]\n[BlackElo \"2100\"]\n[Result \"0-1\"]\n\n1. e4 e5 2. Nf3 d6 0-1\n";

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("gpv-exp-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    fn import(b: &mut Base, pgn: &[u8], origin: &str) {
        let policy = StorePolicy {
            import: ImportPolicy {
                strict: false,
                parse: ParseOptions {
                    illegal: IllegalMovePolicy::KeepPrefix,
                    ..ParseOptions::default()
                },
                ..ImportPolicy::default()
            },
            ..StorePolicy::default()
        };
        b.import(
            pgn,
            SourceMeta {
                origin: origin.into(),
                ..SourceMeta::default()
            },
            &policy,
        )
        .unwrap();
        b.flush().unwrap();
    }

    fn fen_after(san: &str) -> String {
        let mut b = Board::default();
        for t in san.split_whitespace() {
            let r = resolve(&b, t, SanProfile::Strict).unwrap();
            b.play_unchecked(r.mv);
        }
        format!("{b}")
    }

    fn game(b: &Base, event: &str) -> GameId {
        let q = parse(&format!("games where event = \"{event}\"")).unwrap();
        GameId(run(b, &q, &Options::default()).unwrap().rows[0].game)
    }

    fn actor() -> Actor {
        Actor {
            author: "op-1".into(),
            reason: "S3.5".into(),
        }
    }

    fn explore(b: &Base, o: &ExploreOptions) -> Explorer {
        b.explore(&fen_after("e4 e5 Nf3"), o).unwrap()
    }

    /// Materialised (if any) and exact: same answer.
    fn checked(b: &Base, o: &ExploreOptions) -> Explorer {
        let fast = explore(b, o);
        let exact = explore(
            b,
            &ExploreOptions {
                exact: true,
                ..o.clone()
            },
        );
        assert_eq!(exact.source, "I01");
        let strip = |e: &Explorer| Explorer {
            source: String::new(),
            delta: None,
            ..e.clone()
        };
        assert_eq!(strip(&fast), strip(&exact));
        fast
    }

    fn events(e: &Explorer) -> Vec<&str> {
        e.top_games.iter().map(|g| g.event.as_str()).collect()
    }

    #[test]
    fn explorer_counts_games_not_occurrences() {
        let root = temp("hand");
        Base::create(&root, [3; 16]).unwrap();
        let mut b = Base::open_writer(&root).unwrap();
        import(&mut b, CORPUS, "exp.pgn");

        let e = checked(&b, &ExploreOptions::default());
        assert_eq!(e.source, "I01");
        assert_eq!(
            (e.to_move.as_str(), e.games, e.ended, e.setup),
            ("black", 5, 1, 1)
        );
        let m: Vec<(&str, u64)> = e.moves.iter().map(|m| (m.san.as_str(), m.games)).collect();
        assert_eq!(m, vec![("Nc6", 3), ("Nf6", 2)]);
        let nc6 = &e.moves[0];
        // The position after each move: the first four FEN fields, and it
        // can be explored in turn (the user interface walks this way).
        let four = |f: String| f.split(' ').take(4).collect::<Vec<_>>().join(" ");
        for m in &e.moves {
            let after = m.fen_after.clone().expect("fen_after");
            assert_eq!(after, four(fen_after(&format!("e4 e5 Nf3 {}", m.san))));
            let next = b.explore(&after, &ExploreOptions::default()).unwrap();
            assert!(
                next.games >= m.games,
                "{}: {} < {}",
                m.san,
                next.games,
                m.games
            );
        }
        assert_eq!(
            (nc6.white_wins, nc6.draws, nc6.black_wins, nc6.unknown),
            (2, 0, 1, 0)
        );
        assert_eq!(
            nc6.white_elo,
            Some(Mean {
                mean: 2433,
                count: 3
            })
        );
        assert_eq!(
            nc6.black_elo,
            Some(Mean {
                mean: 2250,
                count: 2
            })
        );
        assert_eq!(nc6.score, Some(33.3));
        // 2433 + dp(0.33) = 2433 - 125.
        assert_eq!((nc6.performance, nc6.performance_games), (Some(2308), 3));
        assert_eq!(
            (nc6.first_date.as_deref(), nc6.last_date.as_deref()),
            (Some("2010.01.01"), Some("2020.02.02"))
        );
        let nf6 = &e.moves[1];
        assert_eq!((nf6.white_wins, nf6.draws, nf6.black_wins), (1, 1, 0));
        assert_eq!(nf6.score, Some(25.0));
        assert_eq!(nf6.performance, Some(2400 - 193));
        // Reference games: rating sum, then most recent; incomplete last.
        assert_eq!(events(&e), vec!["e1", "e4", "e0", "e2", "e3"]);
        let page = checked(
            &b,
            &ExploreOptions {
                games_limit: Some(2),
                games_offset: 1,
                ..ExploreOptions::default()
            },
        );
        assert_eq!(
            (events(&page), page.next_offset),
            (vec!["e4", "e0"], Some(3))
        );
        let by_move = checked(
            &b,
            &ExploreOptions {
                games_move: Some("Nf6".into()),
                ..ExploreOptions::default()
            },
        );
        assert_eq!(events(&by_move), vec!["e1", "e4"]);
        // The set-up game, when asked for.
        let with = checked(
            &b,
            &ExploreOptions {
                include_setup: true,
                ..ExploreOptions::default()
            },
        );
        assert_eq!((with.games, with.moves[0].games), (6, 4));

        // Materialised: every position (threshold 1).
        let r = b.build_explorer(1).unwrap();
        assert!(r.snapshot.positions > 10);
        let m = checked(&b, &ExploreOptions::default());
        assert_eq!((m.source.as_str(), m.delta), ("materialised", Some((0, 0))));

        // A later game; a retired game (not a date extreme): delta.
        import(&mut b, LATER, "later.pgn");
        let e2 = game(&b, "e2");
        b.retire_game(b.generation(), e2, &actor()).unwrap();
        let m = checked(&b, &ExploreOptions::default());
        assert_eq!((m.source.as_str(), m.delta), ("materialised", Some((1, 1))));
        assert_eq!(m.games, 5);
        // Back again.
        let v2 = b.versions_of_game(e2).unwrap()[0];
        b.activate_version(b.generation(), e2, v2, &actor())
            .unwrap();
        let m = checked(&b, &ExploreOptions::default());
        assert_eq!((m.source.as_str(), m.delta), ("materialised", Some((1, 0))));
        // Retiring the earliest Nc6 game: no exact subtraction, I01.
        let e0 = game(&b, "e0");
        b.retire_game(b.generation(), e0, &actor()).unwrap();
        assert_eq!(checked(&b, &ExploreOptions::default()).source, "I01");
        b.activate_version(
            b.generation(),
            e0,
            b.versions_of_game(e0).unwrap()[0],
            &actor(),
        )
        .unwrap();

        // Same encounter: e2 is e0.
        b.add_link(
            b.generation(),
            LinkKind::SameEncounter,
            Entity::Game(e2),
            Entity::Game(e0),
            None,
            "test",
            &actor(),
        )
        .unwrap();
        let d = checked(
            &b,
            &ExploreOptions {
                dedup_links: true,
                ..ExploreOptions::default()
            },
        );
        assert_eq!(
            (d.games, d.moves[0].san.as_str(), d.moves[0].games),
            (5, "Nc6", 2)
        );
        assert_eq!(checked(&b, &ExploreOptions::default()).games, 6);

        // A second build; compaction drops the first one's rows.
        let first = r.snapshot.build;
        let second = b.build_explorer(1).unwrap().snapshot.build;
        b.compact(None).unwrap();
        let mut builds = std::collections::BTreeSet::new();
        b.index_scan(IX_EXP, |k, _| {
            builds.insert(u64::from_be_bytes(k[..8].try_into().unwrap()));
            Ok(())
        })
        .unwrap();
        assert_eq!(builds.into_iter().collect::<Vec<_>>(), vec![second]);
        assert_ne!(first, second);
        assert_eq!(
            checked(&b, &ExploreOptions::default()).source,
            "materialised"
        );

        // A purge drops the aggregates: I01 until the next build.
        let e1 = game(&b, "e1");
        b.purge(
            b.generation(),
            &gpv_core::store::purge::PurgeRequest {
                mode: gpv_core::store::purge::PurgeMode::Anonymize,
                drop_elo: false,
                drop_timestamp: false,
                targets: vec![gpv_core::store::purge::PurgeTarget::Game(e1)],
                author: "op-1".into(),
            },
        )
        .unwrap();
        let p = checked(&b, &ExploreOptions::default());
        assert_eq!(p.source, "I01");
        let _ = std::fs::remove_dir_all(&root);
    }
}
