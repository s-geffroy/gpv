//! VQL 0.1 acceptance (S3.1): every query is checked against answers
//! worked out by hand on a small corpus, and the planned execution must
//! return exactly the rows of the reference interpreter (QL08).

#[cfg(test)]
mod s31 {
    use std::path::PathBuf;

    use cozy_chess::Board;
    use gpv_core::catalog::{ImportPolicy, SourceMeta};
    use gpv_core::curation::Actor;
    use gpv_core::pgn::game::{IllegalMovePolicy, ParseOptions};
    use gpv_core::san::{SanProfile, resolve};
    use gpv_core::store::{Base, StorePolicy};
    use gpv_core::vql::exec::{Budget, Options, Page, run, run_all};
    use gpv_core::vql::{Query, VqlError, parse};

    /// g0 the reference game; g1 colours swapped, partial date; g2 out of the
    /// period; g3 same moves as g0's start, unknown date and opponent; g4 cut
    /// at an illegal move (`Ke3`); g5 accented name
    /// (Latin-1, the default encoding), date `2019`: not a PGN date, so unknown.
    const CORPUS: &[u8] = b"[Event \"g0\"]\n[White \"Carlsen, Magnus\"]\n[Black \"Anand, Viswanathan\"]\n[Date \"2016.03.??\"]\n[Result \"1-0\"]\n[WhiteElo \"2850\"]\n\n\
1. e4 c5 2. Nf3 d6 3. d4 cxd4 4. Nxd4 Nf6 5. Nc3 a6 6. Bg5 e6 7. Nd5 exd5 8. exd5 1-0\n\n\
[Event \"g1\"]\n[White \"Anand, Viswanathan\"]\n[Black \"Carlsen, Magnus\"]\n[Date \"2016.??.??\"]\n[Result \"1/2-1/2\"]\n\n\
1. e4 c5 2. Nf3 d6 3. Bb5+ Bd7 4. Bxd7+ Qxd7 1/2-1/2\n\n\
[Event \"g2\"]\n[White \"Carlsen, Magnus\"]\n[Black \"Caruana, Fabiano\"]\n[Date \"2014.12.31\"]\n[Result \"0-1\"]\n[WhiteElo \"2700\"]\n\n\
1. d4 Nf6 2. c4 e6 3. Nf3 d5 0-1\n\n\
[Event \"g3\"]\n[White \"Carlsen,  Magnus\"]\n[Black \"?\"]\n[Date \"????.??.??\"]\n[Result \"*\"]\n\n\
1. e4 c5 2. Nf3 d6 3. d4 cxd4 4. Nxd4 Nf6 5. Nc3 a6 6. Bg5 e6 7. Nd5 *\n\n\
[Event \"g4\"]\n[White \"Carlsen, Magnus\"]\n[Black \"Nobody, A.\"]\n[Date \"2017.05.01\"]\n[Result \"1-0\"]\n\n\
1. e4 c5 2. Nf3 Nc6 3. Ke3 1-0\n\n\
[Event \"g5\"]\n[White \"\xc1nand, V.\"]\n[Black \"Carlsen, Magnus\"]\n[Date \"2019\"]\n[Result \"0-1\"]\n\n\
1. c4 e5 0-1\n";

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("gpv-vql-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    fn policy() -> StorePolicy {
        StorePolicy {
            import: ImportPolicy {
                strict: false,
                parse: ParseOptions {
                    illegal: IllegalMovePolicy::KeepPrefix,
                    ..ParseOptions::default()
                },
                ..ImportPolicy::default()
            },
            ..StorePolicy::default()
        }
    }

    fn import(b: &mut Base, pgn: &[u8], origin: &str) {
        b.import(
            pgn,
            SourceMeta {
                origin: origin.into(),
                ..SourceMeta::default()
            },
            &policy(),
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

    fn events(p: &Page) -> Vec<String> {
        p.rows.iter().map(|r| r.event.clone()).collect()
    }

    fn opts(reference: bool) -> Options {
        Options {
            reference,
            ..Options::default()
        }
    }

    /// Review 2026-12-10, CODE-C2: a version the indexes designate but
    /// that has no record any more is an integrity error, not a version
    /// skipped in silence.
    #[test]
    fn a_version_without_record_is_reported() {
        let root = temp("norecord");
        Base::create(&root, [7; 16]).unwrap();
        let mut b = Base::open_writer(&root).unwrap();
        import(&mut b, CORPUS, "c.pgn");
        let start = fen_after("e4 c5");
        let nd5 = fen_after("e4 c5 Nf3 d6 d4 cxd4 Nxd4 Nf6 Nc3 a6 Bg5 e6 Nd5");
        let queries = [
            // Exact indexes: the sample.
            format!("count games where position = fen \"{start}\""),
            format!("count occurrences where position = fen \"{start}\""),
            "count games where event = \"g0\"".to_string(),
            // Column tables: the sample.
            "count games where white ~ \"carlsen\" and elo.white >= 2800".to_string(),
            "count games where contains moves \"Nf3 d6\"".to_string(),
            // Candidates read one by one, and in batches.
            format!("games where position = fen \"{start}\""),
            format!("games where position = fen \"{start}\" order by date"),
            format!("paths from fen \"{start}\" to fen \"{nd5}\" within 20"),
        ];
        for text in &queries {
            let p = run(&b, &parse(text).unwrap(), &opts(false));
            assert!(p.is_ok(), "{text}: {:?}", p.err());
        }
        b.drop_record(gpv_core::catalog::VersionId(0)).unwrap();
        let mut silent = Vec::new();
        for text in &queries {
            match run(&b, &parse(text).unwrap(), &opts(false)) {
                Err(VqlError::Integrity(_)) => {}
                other => silent.push(format!("{text}: {:?}", other.map(|p| p.count))),
            }
        }
        assert!(silent.is_empty(), "{silent:#?}");
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// Runs a query both ways, checks they agree, returns the events.
    fn both(b: &Base, text: &str) -> Vec<String> {
        let q = parse(text).unwrap_or_else(|e| panic!("{text}: {e}"));
        let planned = run(b, &q, &opts(false)).unwrap_or_else(|e| panic!("{text}: {e}"));
        let reference = run(b, &q, &opts(true)).unwrap();
        assert_eq!(planned.rows, reference.rows, "planned ≠ reference: {text}");
        assert_eq!(planned.completeness, "complete");
        // The JSON form is the same query.
        let json = serde_json::to_string(&q).unwrap();
        let again: Query = serde_json::from_str(&json).unwrap();
        assert_eq!(run(b, &again, &opts(false)).unwrap().rows, planned.rows);
        // Certificate (S3.7b): the whole answer is the reference's, the
        // unknown count by I08 is the reference's, and the domain adds up.
        let certify = Options {
            certify: true,
            ..opts(false)
        };
        let c = run(b, &q, &certify)
            .unwrap_or_else(|e| panic!("{text}: {e}"))
            .certificate
            .unwrap();
        assert_eq!(c.certified, Some(true), "{text}");
        assert!(c.unknown.is_some(), "{text}: unknown not counted");
        assert_eq!(c.domain, c.candidates.saturating_add(c.excluded), "{text}");
        let r = reference.certificate.unwrap();
        assert_eq!(
            planned.certificate.as_ref().unwrap().unknown.or(r.unknown),
            r.unknown,
            "{text}"
        );
        events(&planned)
    }

    fn ev(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_string()).collect()
    }

    /// Queries and their answers, worked out by hand on `CORPUS`.
    fn cases() -> Vec<(String, Vec<&'static str>)> {
        let nd5 = fen_after("e4 c5 Nf3 d6 d4 cxd4 Nxd4 Nf6 Nc3 a6 Bg5 e6 Nd5");
        vec![
            // Simple queries stay simple.
            ("games".into(), vec!["g0", "g1", "g2", "g3", "g4", "g5"]),
            (
                "games where white = \"Carlsen, Magnus\"".into(),
                vec!["g0", "g2", "g3", "g4"],
            ),
            (
                "games where black = \"Carlsen, Magnus\"".into(),
                vec!["g1", "g5"],
            ),
            (
                "games where player ~ \"anand\"".into(),
                vec!["g0", "g1", "g5"],
            ),
            // Either side (K12): g3 has no Black, but its White holds.
            (
                "games where player = \"Carlsen, Magnus\"".into(),
                vec!["g0", "g1", "g2", "g3", "g4", "g5"],
            ),
            ("games where player = \"Nobody, Z.\"".into(), vec![]),
            ("games where event = \"g2\"".into(), vec!["g2"]),
            ("games where result = \"1-0\"".into(), vec!["g0", "g4"]),
            ("games where result = \"*\"".into(), vec!["g3"]),
            // Dates: certain and possible (FIN14); unknown is never a date.
            ("games where date certain in 2016".into(), vec!["g0", "g1"]),
            (
                "games where date certain in 2016.03..2016.04".into(),
                vec!["g0"],
            ),
            (
                "games where date possible in 2016.03.10..2016.04".into(),
                vec!["g0", "g1"],
            ),
            (
                "games where date certain in 2016.03.10..2016.04".into(),
                vec![],
            ),
            ("games where date is unknown".into(), vec!["g3", "g5"]),
            (
                "games where not date is unknown".into(),
                vec!["g0", "g1", "g2", "g4"],
            ),
            // Ratings: unknown stays unknown under `not` (Kleene).
            ("games where elo.white >= 2800".into(), vec!["g0"]),
            ("games where not elo.white >= 2800".into(), vec!["g2"]),
            (
                "games where elo.white is unknown".into(),
                vec!["g1", "g3", "g4", "g5"],
            ),
            // Lines, sequences, positions, patterns, material. g4 was cut:
            // what follows the cut is unknown, for the predicate and for its
            // negation.
            (
                "games where line \"1. e4 c5 2. Nf3 d6\"".into(),
                vec!["g0", "g1", "g3"],
            ),
            ("games where line \"e4 c5 Nf3 Nc6 d4\"".into(), vec![]),
            (
                "games where not line \"e4 c5 Nf3 Nc6 d4\"".into(),
                vec!["g0", "g1", "g2", "g3", "g5"],
            ),
            ("games where contains moves \"Nd5 exd5\"".into(), vec!["g0"]),
            (
                "games where contains moves \"Nd5\"".into(),
                vec!["g0", "g3"],
            ),
            (
                "games where not contains moves \"Nd5\"".into(),
                vec!["g1", "g2", "g5"],
            ),
            // Groups in order, any number of half-moves in between; g4 is
            // cut before it could play them: unknown.
            (
                "games where contains moves \"Nf3\" then \"Nd5 exd5\"".into(),
                vec!["g0"],
            ),
            (
                "games where contains moves \"e4\" then \"d4\" then \"Nd5\"".into(),
                vec!["g0", "g3"],
            ),
            (
                "games where contains moves \"c5\" then \"e6\"".into(),
                vec!["g0", "g3"],
            ),
            (
                "games where contains moves \"Nd5\" then \"Nf3\"".into(),
                vec![],
            ),
            (
                "games where not contains moves \"Nd5\" then \"Nf3\"".into(),
                vec!["g0", "g1", "g2", "g3", "g5"],
            ),
            // The position after these moves, by any move order: g2 plays
            // d4 Nf6 c4 e6.
            (
                "games where reaches line \"c4 e6 d4 Nf6\"".into(),
                vec!["g2"],
            ),
            ("games where line \"c4 e6 d4 Nf6\"".into(), vec![]),
            (
                "games where reaches line \"Nf3 d6 e4 c5\"".into(),
                vec!["g0", "g1", "g3"],
            ),
            // Exact pawn structures: these pawns and no other, the pieces
            // free. After 3...cxd4 until 5...a6 in g0 and g3.
            (
                "games where reaches pawns { white a2 b2 c2 e4 f2 g2 h2; \
                 black a7 b7 d6 e7 f7 g7 h7 }"
                    .into(),
                vec!["g0", "g3"],
            ),
            (
                format!("games where reaches pawns fen \"{}\"", fen_after("c4 e5")),
                vec!["g5"],
            ),
            ("games where reaches pawns { white; black }".into(), vec![]),
            (
                format!("games where position = fen \"{nd5}\""),
                vec!["g0", "g3"],
            ),
            (
                "games where reaches pattern { white N on d5; black P on {d6, e6} }".into(),
                vec!["g0", "g3"],
            ),
            (
                "games where reaches material \"KQRRBBNNPPPPPPPkqrrbbnnppppppp\"".into(),
                vec!["g0", "g3"],
            ),
            (
                "games where plies >= 4".into(),
                vec!["g0", "g1", "g2", "g3", "g4"],
            ),
            ("games where plies < 3".into(), vec!["g5"]),
            // S4, `ix_plies`: every comparison; g4 is cut after 4 plies, so
            // `= 4` and `<= 4` are unknown on it, `> 3` true.
            ("games where plies = 6".into(), vec!["g2"]),
            ("games where plies = 4".into(), vec![]),
            ("games where plies <= 4".into(), vec!["g5"]),
            ("games where plies > 13".into(), vec!["g0"]),
            // g4: `< 7` unknown (its real length may exceed it).
            ("games where plies > 3 and plies < 7".into(), vec!["g2"]),
            (
                "games where plies != 6".into(),
                vec!["g0", "g1", "g3", "g5"],
            ),
            ("games where plies > 4294967295".into(), vec![]),
            // OR with an unknown operand (Kleene): true wins.
            (
                "games where date certain in 2016 or white = \"Carlsen, Magnus\"".into(),
                vec!["g0", "g1", "g2", "g3", "g4"],
            ),
            // The reference query of the topo (§3.1).
            (
                "games where white = \"Carlsen, Magnus\" and date certain in 2015..2020 \
             and reaches pattern { white N on d5; black P on {d6, e6} } \
             and line \"e4 c5 Nf3 d6\""
                    .into(),
                vec!["g0"],
            ),
            // Order by date: unknown dates last.
            (
                "games order by date".into(),
                vec!["g2", "g1", "g0", "g4", "g3", "g5"],
            ),
            // Reversed (K16): most recent end of period first, unknown
            // dates still last; identifiers from the largest.
            (
                "games order by date desc".into(),
                vec!["g4", "g1", "g0", "g2", "g3", "g5"],
            ),
            (
                "games order by id desc".into(),
                vec!["g5", "g4", "g3", "g2", "g1", "g0"],
            ),
            // Open periods (K16).
            (
                "games where date certain since 2016".into(),
                vec!["g0", "g1", "g4"],
            ),
            (
                "games where date possible before 2016.02".into(),
                vec!["g1", "g2"],
            ),
            (
                "games where date certain after 2016.03.31".into(),
                vec!["g4"],
            ),
        ]
    }

    #[test]
    fn vql_answers_and_plans_agree_with_the_reference() {
        let root = temp("answers");
        Base::create(&root, [9; 16]).unwrap();
        let mut b = Base::open_writer(&root).unwrap();
        import(&mut b, CORPUS, "vql.pgn");
        assert_eq!(b.version_ids().unwrap().len(), 6);

        let nd5 = fen_after("e4 c5 Nf3 d6 d4 cxd4 Nxd4 Nf6 Nc3 a6 Bg5 e6 Nd5");
        let cases = cases();
        for (text, expected) in &cases {
            assert_eq!(&both(&b, text), &ev(expected), "{text}");
        }

        // Occurrences: one row per (version, ply).
        let q = parse(&format!("occurrences where position = fen \"{nd5}\"")).unwrap();
        let p = run(&b, &q, &opts(false)).unwrap();
        let rows: Vec<(String, Option<u16>)> =
            p.rows.iter().map(|r| (r.event.clone(), r.ply)).collect();
        assert_eq!(rows, vec![("g0".into(), Some(13)), ("g3".into(), Some(13))]);
        assert!(parse("occurrences where white = \"x\"").is_ok());
        assert!(matches!(
            run(
                &b,
                &parse("occurrences where white = \"x\"").unwrap(),
                &opts(false)
            ),
            Err(VqlError::Invalid(_))
        ));

        // Exact indexes (K01): a position, alone or with conjuncts the
        // facts decide, is counted from I01 without replay; a sample is
        // replayed and confirmed. Same answers as the reference.
        let start = fen_after("e4 c5");
        for text in [
            format!("count games where position = fen \"{nd5}\""),
            format!("count games where position = fen \"{start}\" and result = \"1-0\""),
            format!("count games where position = fen \"{start}\" and not elo.white >= 2700"),
            format!("count occurrences where position = fen \"{start}\""),
            format!("count moves where position = fen \"{start}\" and result = \"1-0\""),
        ] {
            let q = parse(&format!("explain {text}")).unwrap();
            let fast = run(&b, &q, &opts(false)).unwrap();
            let slow = run(&b, &q, &opts(true)).unwrap();
            assert_eq!((fast.count, fast.games), (slow.count, slow.games), "{text}");
            let plan = fast.plan.as_ref().unwrap();
            assert_eq!(plan.replayed, 0, "{text}: {}", plan.reason);
            assert!(plan.reason.contains("without reading"), "{text}");
            let sample = &fast.certificate.as_ref().unwrap().sample;
            assert!(sample.confirmed > 0, "{text}");
            let unknown = |p: &Page| p.certificate.as_ref().unwrap().unknown;
            if let (Some(a), Some(b)) = (unknown(&fast), unknown(&slow)) {
                assert_eq!(a, b, "{text}");
            }
        }
        // Indexed tags are exact too (K18): `=` and `~`, alone, with each
        // other, with a position or the facts.
        for text in [
            "count games where event = \"g1\"".to_string(),
            "count games where event ~ \"G\"".to_string(),
            "count games where event ~ \"g\" and result = \"1-0\"".to_string(),
            "count games where event ~ \"g\" and not elo.white >= 2800".to_string(),
            format!("count games where event ~ \"g\" and position = fen \"{start}\""),
            format!("count moves where position = fen \"{start}\" and event ~ \"g\""),
        ] {
            let q = parse(&format!("explain {text}")).unwrap();
            let fast = run(&b, &q, &opts(false)).unwrap();
            let slow = run(&b, &q, &opts(true)).unwrap();
            assert_eq!((fast.count, fast.games), (slow.count, slow.games), "{text}");
            let plan = fast.plan.as_ref().unwrap();
            assert!(
                plan.reason.contains("without reading"),
                "{text}: {}",
                plan.reason
            );
            assert!(
                fast.certificate.as_ref().unwrap().sample.confirmed > 0,
                "{text}"
            );
        }
        // Not exact: a predicate that needs the moves is replayed.
        let q = parse(&format!(
            "explain count games where position = fen \"{start}\" and contains moves \"Nd5\""
        ))
        .unwrap();
        let p = run(&b, &q, &opts(false)).unwrap();
        assert!(p.plan.unwrap().replayed > 0);
        assert_eq!(p.certificate.unwrap().sample.confirmed, 0);

        // Count is exact and returns no rows.
        let c = run(
            &b,
            &parse("count games where player ~ \"anand\"").unwrap(),
            &opts(false),
        )
        .unwrap();
        assert_eq!((c.count, c.rows.len()), (Some(3), 0));

        // EXPLAIN: an anchored query goes through I01, a name query scans.
        let e = run(
            &b,
            &parse("explain games where white = \"Carlsen, Magnus\" and line \"e4 c5 Nf3 d6\"")
                .unwrap(),
            &opts(false),
        )
        .unwrap();
        let plan = e.plan.unwrap();
        // I01 (the line) ∩ I03 (the name): g0 and g3.
        assert_eq!(plan.strategy, "index I01 I03");
        assert_eq!((plan.candidates, plan.matched), (2, 2));
        assert_eq!(plan.anchors.len(), 2);
        assert!(e.rows.is_empty());
        let e = run(
            &b,
            &parse("explain games where repetition >= 2 or white = \"x\"").unwrap(),
            &opts(false),
        )
        .unwrap();
        assert_eq!(e.plan.unwrap().strategy, "scan");
        // The plies are indexed since S4 (`ix_plies`): the union is planned.
        let e = run(
            &b,
            &parse("explain games where plies > 3 or white = \"x\"").unwrap(),
            &opts(false),
        )
        .unwrap();
        assert_eq!(e.plan.unwrap().strategy, "index I03 I05");
        let e = run(
            &b,
            &parse("explain games where white = \"x\"").unwrap(),
            &opts(false),
        )
        .unwrap();
        let plan = e.plan.unwrap();
        assert_eq!((plan.strategy.as_str(), plan.candidates), ("index I03", 0));

        // Invalid meaning is refused, not answered.
        for bad in [
            "games where line \"e4 e4\"",
            "games where position = fen \"not a fen\"",
            "games where date certain in 2020..2010",
            "games where reaches material \"KQ\"",
            "games limit 501",
        ] {
            assert!(
                matches!(
                    run(&b, &parse(bad).unwrap(), &opts(false)),
                    Err(VqlError::Invalid(_))
                ),
                "{bad}"
            );
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn pages_cursors_budgets_and_generations() {
        let root = temp("pages");
        Base::create(&root, [9; 16]).unwrap();
        let mut b = Base::open_writer(&root).unwrap();
        import(&mut b, CORPUS, "vql.pgn");

        // Pages of 4, 4... concatenate to the whole result, in order.
        let mut q = parse("games limit 4").unwrap();
        let p1 = run(&b, &q, &opts(false)).unwrap();
        assert_eq!(events(&p1), ev(&["g0", "g1", "g2", "g3"]));
        let cursor = p1.next.clone().unwrap();
        q.after = Some(cursor.clone());
        let p2 = run(&b, &q, &opts(false)).unwrap();
        assert_eq!(events(&p2), ev(&["g4", "g5"]));
        assert_eq!(p2.next, None);
        // Same with order by date, pages of 2.
        let mut q = parse("games order by date limit 2").unwrap();
        let mut all = Vec::new();
        loop {
            let p = run(&b, &q, &opts(false)).unwrap();
            all.extend(events(&p));
            match p.next {
                Some(c) => q.after = Some(c),
                None => break,
            }
        }
        assert_eq!(all, ev(&["g2", "g1", "g0", "g4", "g3", "g5"]));
        // One pass without pages: the same rows, no cursor.
        for (reference, text) in [
            (false, "games order by date limit 2"),
            (true, "games limit 4"),
        ] {
            let whole = run_all(&b, &parse(text).unwrap(), &opts(reference)).unwrap();
            assert_eq!(whole.next, None);
            assert_eq!(whole.rows.len(), 6);
        }
        let whole = run_all(&b, &parse("games order by date").unwrap(), &opts(false)).unwrap();
        assert_eq!(events(&whole), all);

        // A cursor belongs to its query.
        let mut other = parse("games where result = \"1-0\" limit 4").unwrap();
        other.after = Some(cursor.clone());
        assert!(matches!(
            run(&b, &other, &opts(false)),
            Err(VqlError::Cursor(_))
        ));
        let mut junk = parse("games").unwrap();
        junk.after = Some("zz".into());
        assert!(matches!(
            run(&b, &junk, &opts(false)),
            Err(VqlError::Cursor(_))
        ));

        // Budget: an error unless a partial result is asked for, and then
        // declared incomplete with its coverage.
        let q = parse("games").unwrap();
        let tight = Options {
            budget: Budget {
                max_versions: Some(2),
                partial: false,
            },
            reference: true,
            ..Options::default()
        };
        assert!(matches!(run(&b, &q, &tight), Err(VqlError::Budget(_))));
        let partial = Options {
            budget: Budget {
                max_versions: Some(2),
                partial: true,
            },
            reference: true,
            ..Options::default()
        };
        let p = run(&b, &q, &partial).unwrap();
        assert_eq!(p.completeness, "incomplete");
        assert_eq!(events(&p), ev(&["g0", "g1"]));
        assert!(p.coverage.unwrap().contains("2 of 6"));

        // A new generation invalidates the cursor: never resumed elsewhere.
        let before = b.generation();
        import(
            &mut b,
            b"[Event \"g6\"]\n[White \"Carlsen, Magnus\"]\n[Result \"1-0\"]\n\n1. f4 1-0\n",
            "more.pgn",
        );
        assert!(b.generation() > before);
        let mut q = parse("games limit 4").unwrap();
        q.after = Some(cursor);
        assert!(matches!(
            run(&b, &q, &opts(false)),
            Err(VqlError::Cursor(_))
        ));

        // A retired game leaves the domain (active versions only).
        let g5 = run(
            &b,
            &parse("games where event = \"g5\"").unwrap(),
            &opts(false),
        )
        .unwrap();
        let game = gpv_core::catalog::GameId(g5.rows[0].game);
        let generation = b.generation();
        b.retire_game(
            generation,
            game,
            &Actor {
                author: "test".into(),
                reason: "vql".into(),
            },
        )
        .unwrap();
        b.flush().unwrap();
        assert_eq!(
            both(&b, "games where black = \"Carlsen, Magnus\""),
            ev(&["g1"])
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn certainty_of_emptiness() {
        let root = temp("certain");
        Base::create(&root, [9; 16]).unwrap();
        let mut b = Base::open_writer(&root).unwrap();
        import(&mut b, CORPUS, "vql.pgn");
        let cert = |b: &Base, text: &str, o: Options| {
            run(b, &parse(text).unwrap(), &o)
                .unwrap_or_else(|e| panic!("{text}: {e}"))
                .certificate
                .unwrap()
        };
        let listing = Options {
            list_unknown: true,
            ..opts(false)
        };
        let version_of = |b: &Base, event: &str| {
            run(
                b,
                &parse(&format!("games where tag \"Event\" = \"{event}\"")).unwrap(),
                &opts(false),
            )
            .unwrap()
            .rows[0]
                .version
        };

        // Nothing found, nothing unknown: certain.
        let c = cert(&b, "games where white = \"Nobody, Z.\"", listing.clone());
        assert_eq!((c.domain, c.empty, c.unknown), (6, Some(true), Some(0)));
        assert_eq!(c.excluded_by, vec!["I03"]);
        assert_eq!(c.domain, c.candidates.saturating_add(c.excluded));
        assert!(c.verdict.starts_with("empty, certain"), "{}", c.verdict);
        assert_eq!(c.certainty, "certain");
        assert!(c.sample.checked > 0 && c.sample.checked <= c.excluded);
        assert_eq!(c.unknown_versions, Some(Vec::new()));
        assert_eq!(c.not_searched.variations, "not searched (in game)");
        assert_eq!(c.not_searched.rejected_records, 0);

        // Nothing found, but g3 has no Black: it could be him.
        let c = cert(&b, "games where black = \"Nobody, Z.\"", listing.clone());
        assert_eq!((c.empty, c.unknown), (Some(true), Some(1)));
        assert_eq!(c.unknown_versions, Some(vec![version_of(&b, "g3")]));
        assert!(
            c.verdict.starts_with("empty for the known data"),
            "{}",
            c.verdict
        );
        assert_eq!(c.certainty, "uncertain");
        // A page that stops early does not settle the query.
        let c = cert(
            &b,
            "games where white = \"Carlsen, Magnus\" limit 1",
            opts(false),
        );
        assert_eq!((c.empty, c.certainty), (None, "partial"));

        // Unknown dates (g3 `????.??.??`, g5 `2019`).
        let c = cert(
            &b,
            "games where date certain in 2030..2031",
            listing.clone(),
        );
        assert_eq!((c.empty, c.unknown), (Some(true), Some(2)));
        let mut both = vec![version_of(&b, "g3"), version_of(&b, "g5")];
        both.sort_unstable();
        assert_eq!(c.unknown_versions, Some(both));

        // Either side (K12): unknown where a name is missing and the
        // other side does not hold, counted without reading the version.
        let c = cert(&b, "games where player = \"Nobody, Z.\"", listing.clone());
        assert_eq!((c.empty, c.unknown), (Some(true), Some(1)));
        assert_eq!(c.unknown_versions, Some(vec![version_of(&b, "g3")]));
        assert!(c.unknown_how.contains("I03"), "{}", c.unknown_how);
        let c = cert(
            &b,
            "games where player = \"Carlsen, Magnus\"",
            listing.clone(),
        );
        assert_eq!((c.empty, c.unknown), (Some(false), Some(0)));

        // A cut game may play the move after the cut.
        let c = cert(&b, "games where move \"Qh5\"", listing.clone());
        assert_eq!((c.empty, c.unknown), (Some(true), Some(1)));
        assert_eq!(c.unknown_versions, Some(vec![version_of(&b, "g4")]));

        // Kleene: `not` keeps the unknown; `and` with a false conjunct
        // drops it.
        let c = cert(&b, "games where not black = \"Nobody, Z.\"", opts(false));
        assert_eq!((c.empty, c.unknown), (Some(false), Some(1)));
        let c = cert(
            &b,
            "games where black = \"Nobody, Z.\" and white = \"Nobody, Z.\"",
            opts(false),
        );
        assert_eq!((c.empty, c.unknown), (Some(true), Some(0)));

        // A tag outside I05 is not in I08: the query scans, and a full
        // scan counts the unknown versions itself (g0 and g2 only have a
        // White rating).
        let c = cert(&b, "games where tag \"WhiteElo\" = \"1\"", opts(false));
        assert_eq!((c.empty, c.unknown), (Some(true), Some(4)));
        assert_eq!(c.excluded, 0);
        // A page that stops before the end of that scan does not count
        // them; certify does.
        let text = "games where tag \"WhiteElo\" ~ \"\" limit 1";
        let c = cert(&b, text, opts(false));
        assert_eq!((c.empty, c.unknown), (None, None));
        assert!(c.verdict.contains("certify"), "{}", c.verdict);
        let c = cert(
            &b,
            text,
            Options {
                certify: true,
                ..opts(false)
            },
        );
        assert_eq!(
            (c.certified, c.empty, c.unknown),
            (Some(true), Some(false), Some(4))
        );

        // The same seed draws the same sample.
        let seeded = Options {
            seed: Some(7),
            ..opts(false)
        };
        let a = cert(&b, "games where white = \"Nobody, Z.\"", seeded.clone());
        let z = cert(&b, "games where white = \"Nobody, Z.\"", seeded.clone());
        assert_eq!(a.sample, z.sample);
        assert_eq!(a.sample.seed, 7);

        // A page that stops early does not settle the query.
        let c = cert(&b, "games limit 2", opts(false));
        assert_eq!(c.empty, None);
        assert_eq!(c.unknown, Some(0));

        // Paths have no certificate; certify refuses them.
        let paths = parse(&format!(
            "paths from fen \"{}\" to fen \"{}\" within 2",
            fen_after(""),
            fen_after("e4 c5")
        ));
        if let Ok(q) = paths {
            assert!(run(&b, &q, &opts(false)).unwrap().certificate.is_none());
            let certify = Options {
                certify: true,
                ..opts(false)
            };
            assert!(matches!(run(&b, &q, &certify), Err(VqlError::Invalid(_))));
        }

        // A base indexed before I08: reindex adds it alone.
        drop(b);
        let name = std::fs::read_to_string(root.join("CURRENT")).unwrap();
        let path = root.join("manifests").join(name.trim());
        let mut m: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        m["index"]["absent"] = serde_json::Value::Bool(false);
        std::fs::write(&path, serde_json::to_vec_pretty(&m).unwrap()).unwrap();
        let mut b = Base::open_writer(&root).unwrap();
        assert!(!b.index_coverage().unwrap().absent);
        let c = cert(&b, "games where black = \"Nobody, Z.\"", opts(false));
        // Without I08, an empty answer is counted over the whole domain
        // (K14), the slow way.
        assert_eq!(c.unknown, Some(1));
        assert!(
            c.unknown_how.starts_with("empty answer"),
            "{}",
            c.unknown_how
        );
        let r = b.reindex(100).unwrap();
        assert_eq!((r.versions, r.trajectories), (6, 0));
        assert!(b.index_coverage().unwrap().absent);
        let c = cert(&b, "games where black = \"Nobody, Z.\"", opts(false));
        assert_eq!(c.unknown, Some(1));
        assert!(c.unknown_how.starts_with("I08"), "{}", c.unknown_how);
        let _ = std::fs::remove_dir_all(&root);

        // Records that no query sees: an aborted strict import leaves a
        // record not published and one rejected; a partial reimport then
        // publishes the legal one. Read from the journal's suspect
        // sources, the count equals a full read of the observations.
        let root = temp("unpublished");
        Base::create(&root, [9; 16]).unwrap();
        let mut b = Base::open_writer(&root).unwrap();
        let bad = b"[Event \"ok\"]\n\n1. e4 e5 *\n\n[Event \"bad\"]\n\n1. e5 *\n";
        let meta = || SourceMeta {
            origin: "bad.pgn".into(),
            ..SourceMeta::default()
        };
        b.import(&bad[..], meta(), &StorePolicy::default()).unwrap();
        b.flush().unwrap();
        let u = b.unpublished_records().unwrap();
        assert_eq!((u.rejected, u.not_published), (1, 1));
        assert_eq!(u, b.unpublished_by_scan().unwrap());
        b.import(&bad[..], meta(), &policy()).unwrap();
        b.flush().unwrap();
        let u = b.unpublished_records().unwrap();
        assert_eq!(u, b.unpublished_by_scan().unwrap());
        assert_eq!(u.not_published, 0);
        let c = cert(&b, "games", opts(false));
        assert_eq!(c.not_searched.not_published_records, 0);
        assert_eq!(c.not_searched.rejected_records, u.rejected);
        // A base written before the manifest kept these counts: read from
        // the suspect sources, then counted again by a reindex.
        drop(b);
        let name = std::fs::read_to_string(root.join("CURRENT")).unwrap();
        let path = root.join("manifests").join(name.trim());
        let mut m: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert!(m.as_object_mut().unwrap().remove("unpublished").is_some());
        std::fs::write(&path, serde_json::to_vec_pretty(&m).unwrap()).unwrap();
        let mut b = Base::open_writer(&root).unwrap();
        assert_eq!(b.unpublished_records().unwrap(), u);
        b.reindex(100).unwrap();
        let name = std::fs::read_to_string(root.join("CURRENT")).unwrap();
        let m: serde_json::Value = serde_json::from_slice(
            &std::fs::read(root.join("manifests").join(name.trim())).unwrap(),
        )
        .unwrap();
        assert!(m.get("unpublished").is_some());
        assert_eq!(b.unpublished_records().unwrap(), u);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Removes the index coverage from the current manifest, as a base
    /// written before S3.2 (or by an older writer) has none.
    fn drop_coverage(root: &std::path::Path) {
        let name = std::fs::read_to_string(root.join("CURRENT")).unwrap();
        let path = root.join("manifests").join(name.trim());
        let mut m: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert!(m.as_object_mut().unwrap().remove("index").is_some());
        std::fs::write(&path, serde_json::to_vec_pretty(&m).unwrap()).unwrap();
    }

    #[test]
    fn indexes_are_used_only_when_complete_and_rebuilt_by_reindex() {
        let root = temp("reindex");
        Base::create(&root, [9; 16]).unwrap();
        let mut b = Base::open_writer(&root).unwrap();
        import(&mut b, CORPUS, "vql.pgn");
        assert!(b.index_coverage().is_some(), "a new base is indexed");
        drop(b);
        drop_coverage(&root);

        // Without coverage: correct answers, by scan.
        let b = Base::open(&root).unwrap();
        assert!(b.index_coverage().is_none());
        for (text, expected) in &cases() {
            assert_eq!(&both(&b, text), &ev(expected), "{text}");
        }
        // The secondary indexes are under test: not the column tables.
        let explain = |b: &Base, text: &str| {
            let o = Options {
                columns: Some(false),
                ..opts(false)
            };
            run(b, &parse(text).unwrap(), &o).unwrap().plan.unwrap()
        };
        let p = explain(&b, "explain games where white = \"Carlsen, Magnus\"");
        assert_eq!(p.strategy, "scan");
        assert!(p.reason.contains("reindex"), "{}", p.reason);
        drop(b);

        // Reindex in batches of two: three generations for the versions
        // (I03–I05), three for their plies (S4), three for the trajectories
        // (I02), one to declare; then the indexes are used again, with the
        // same answers.
        let mut b = Base::open_writer(&root).unwrap();
        let before = b.generation();
        let r = b.reindex(2).unwrap();
        assert_eq!((r.versions, r.trajectories, r.generations), (12, 6, 10));
        assert_eq!(b.generation(), before + 10);
        assert!(b.index_coverage().unwrap().plies);
        assert!(b.index_coverage().unwrap().moves);
        assert!(b.index_coverage().unwrap().absent);
        assert!(b.index_coverage().is_some());
        for (text, expected) in &cases() {
            assert_eq!(&both(&b, text), &ev(expected), "{text}");
        }
        let p = explain(
            &b,
            "explain games where white ~ \"carlsen\" and date certain in 2016..2017 \
             and result = \"1-0\" and elo.white >= 2800",
        );
        assert_eq!(p.strategy, "index I03 I04 I05");
        assert_eq!((p.candidates, p.matched), (1, 1));
        // Compaction keeps them (duplicates merged).
        b.compact(None).unwrap();
        assert!(b.index_coverage().is_some());
        for (text, expected) in &cases() {
            assert_eq!(&both(&b, text), &ev(expected), "{text}");
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_purge_keeps_the_indexes_exact() {
        use gpv_core::catalog::VersionId;
        use gpv_core::curation::Color;
        use gpv_core::store::purge::{PurgeMode, PurgeRequest, PurgeTarget};

        let root = temp("purge");
        Base::create(&root, [9; 16]).unwrap();
        let mut b = Base::open_writer(&root).unwrap();
        import(&mut b, CORPUS, "vql.pgn");
        let g0 = run(
            &b,
            &parse("games where event = \"g0\"").unwrap(),
            &opts(false),
        )
        .unwrap();
        let v0 = VersionId(g0.rows[0].version);
        let r = b
            .purge(
                b.generation(),
                &PurgeRequest {
                    mode: PurgeMode::Pseudonymize,
                    drop_elo: true,
                    drop_timestamp: false,
                    targets: vec![PurgeTarget::Side {
                        version: v0,
                        color: Color::White,
                    }],
                    author: "op-1".into(),
                },
            )
            .unwrap();
        assert_eq!(r.versions_rewritten, 1);
        // The name is still written in g2, g3 and g4: the proof reports
        // it, and its dictionary entry stays, so `~` still finds them.
        assert!(!r.remaining.is_empty());
        assert_eq!(b.index_coverage().unwrap().outside, vec![v0.0]);
        assert_eq!(
            both(&b, "games where white ~ \"carlsen\""),
            ev(&["g2", "g3", "g4"])
        );
        assert_eq!(both(&b, "games where elo.white >= 2800"), ev(&[]));
        // S4: the rewritten version lost its fact; counts on the facts
        // evaluate it from its record, as the reference does.
        assert_eq!(b.fact(v0).unwrap(), None);
        for q in [
            "count games where elo.white >= 2800",
            "count games where elo.white >= 2000 or plies > 0",
            "count games where not result = \"1-0\"",
        ] {
            let count = |reference: bool| {
                let p = run(
                    &b,
                    &parse(q).unwrap(),
                    &gpv_core::vql::exec::Options {
                        reference,
                        ..gpv_core::vql::exec::Options::default()
                    },
                )
                .unwrap();
                (p.count, p.games, p.certificate.unwrap().unknown)
            };
            assert_eq!(count(false), count(true), "{q}");
        }
        // What the base holds (discovery), the rewritten version included,
        // against the reference interpreter.
        let reference = |q: &str| run(&b, &parse(q).unwrap(), &opts(true)).unwrap().count;
        let c = b.content().unwrap();
        assert_eq!(Some(c.games), reference("count games"));
        for r in &c.results {
            if r.result != "?" {
                let q = format!("count games where result = \"{}\"", r.result);
                assert_eq!(Some(r.games), reference(&q), "{q}");
            }
        }
        let fields = c.fields.unwrap();
        assert_eq!(fields.len(), 15);
        for f in fields.iter().take(6) {
            let q = format!("count games where {} is not unknown", f.field);
            assert_eq!(Some(f.games), reference(&q), "{q}");
        }
        assert_eq!(c.first_date.as_deref(), Some("2014.12.31"));
        assert_eq!(c.last_date.as_deref(), Some("2017.05.01"));
        // g0 is reached under its pseudonym, through `outside`.
        let token = run(
            &b,
            &parse("games where event = \"g0\"").unwrap(),
            &opts(false),
        )
        .unwrap()
        .rows[0]
            .white
            .clone();
        assert_ne!(token, "Carlsen, Magnus");
        assert_eq!(
            both(&b, &format!("games where white = \"{token}\"")),
            ev(&["g0"])
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn grouped_counts() {
        let root = temp("groups");
        Base::create(&root, [9; 16]).unwrap();
        let mut b = Base::open_writer(&root).unwrap();
        import(&mut b, CORPUS, "vql.pgn");
        let groups = |text: &str| {
            let p = run(&b, &parse(text).unwrap(), &opts(false)).unwrap();
            let g: Vec<(String, u64)> = p
                .groups
                .clone()
                .unwrap()
                .into_iter()
                .map(|g| (g.key, g.count))
                .collect();
            (p, g)
        };
        let s = |k: &str, n: u64| (k.to_string(), n);
        let (p, g) = groups("count games by result");
        assert_eq!(
            g,
            vec![s("0-1", 2), s("1-0", 2), s("*", 1), s("1/2-1/2", 1)]
        );
        assert_eq!((p.count, p.groups_total), (Some(6), Some(4)));
        assert_eq!(p.certificate.unwrap().certainty, "certain");
        // `2019` is not a PGN date: unknown, like `????.??.??`.
        let (_, g) = groups("count games by year");
        assert_eq!(g, vec![s("2016", 2), s("?", 2), s("2014", 1), s("2017", 1)]);
        let (p, g) =
            groups("count games where white = \"Carlsen, Magnus\" group by result limit 1");
        assert_eq!(
            (g, p.groups_total, p.count),
            (vec![s("1-0", 2)], Some(3), Some(4))
        );
        // An explorer: the moves played after 1.e4 c5 2.Nf3.
        let after = fen_after("e4 c5 Nf3");
        let (p, g) = groups(&format!(
            "count moves where position = fen \"{after}\" by move"
        ));
        assert_eq!(g, vec![s("d6", 3), s("Nc6", 1)]);
        assert_eq!(p.games, Some(4));
        // On the facts (fast) and row by row (reference): the same groups.
        for text in [
            "count games by result",
            "count games by year",
            "count games by month",
            "count games where elo.white > 2000 or result = \"0-1\" by result",
            "count games where date possible in 2016 by month",
        ] {
            let q = parse(text).unwrap();
            let fast = run(&b, &q, &opts(false)).unwrap();
            let slow = run(&b, &q, &opts(true)).unwrap();
            assert_eq!(fast.groups, slow.groups, "{text}");
            assert_eq!(fast.count, slow.count, "{text}");
        }
        // `by move` from the materialised explorer (K17), brought up to
        // date by a game imported later that reaches the position twice.
        b.build_explorer(1).unwrap();
        import(
            &mut b,
            b"[Event \"g6\"]\n[Result \"*\"]\n\n1. e4 c5 2. Nf3 Nc6 3. Ng1 Nb8 4. Nf3 d6 *\n",
            "late.pgn",
        );
        let groups = |text: &str| {
            let p = run(&b, &parse(text).unwrap(), &opts(false)).unwrap();
            let g: Vec<(String, u64)> = p
                .groups
                .clone()
                .unwrap()
                .into_iter()
                .map(|g| (g.key, g.count))
                .collect();
            (p, g)
        };
        let reached = fen_after("e4 c5 Nf3");
        assert!(b.explorer_move_counts(&reached).unwrap().is_some());
        for at in ["e4 c5 Nf3", "e4", "d4 Nf6"] {
            let text = format!(
                "count moves where position = fen \"{}\" by move",
                fen_after(at)
            );
            let q = parse(&text).unwrap();
            let fast = run(&b, &q, &opts(false)).unwrap();
            let slow = run(&b, &q, &opts(true)).unwrap();
            assert_eq!(fast.groups, slow.groups, "{text}");
            assert_eq!((fast.count, fast.games), (slow.count, slow.games), "{text}");
        }
        let (p, g) = groups(&format!(
            "count moves where position = fen \"{reached}\" by move"
        ));
        assert_eq!(g, vec![s("d6", 4), s("Nc6", 2)]);
        assert_eq!((p.count, p.games), (Some(6), Some(5)));
        // Empty: no group, and the certificate says whether that is certain:
        // g6 has no White name, so it could be Nobody's.
        let (p, g) = groups("count games where white = \"Nobody, Z.\" by result");
        assert!(g.is_empty());
        let c = p.certificate.unwrap();
        assert_eq!((c.certainty, c.unknown), ("uncertain", Some(1)));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn players_by_curated_entity() {
        use gpv_core::curation::{Color, Entity, LinkKind};
        let root = temp("entity");
        Base::create(&root, [9; 16]).unwrap();
        let mut b = Base::open_writer(&root).unwrap();
        import(&mut b, CORPUS, "vql.pgn");
        let version = |b: &Base, e: &str| {
            let p = run(
                b,
                &parse(&format!("games where event = \"{e}\"")).unwrap(),
                &opts(false),
            );
            gpv_core::catalog::VersionId(p.unwrap().rows[0].version)
        };
        let actor = Actor {
            author: "curator".into(),
            reason: "vql".into(),
        };
        let (v0, v2, v5) = (version(&b, "g0"), version(&b, "g2"), version(&b, "g5"));
        let p = b.create_player(b.generation(), &actor).unwrap();
        let q = b.create_player(b.generation(), &actor).unwrap();
        b.attribute_mention(b.generation(), v0, Color::White, 0, p, &actor)
            .unwrap();
        b.attribute_mention(b.generation(), v5, Color::Black, 0, p, &actor)
            .unwrap();
        b.attribute_mention(b.generation(), v2, Color::White, 0, q, &actor)
            .unwrap();
        b.add_link(
            b.generation(),
            LinkKind::SameEntity,
            Entity::Player(p),
            Entity::Player(q),
            None,
            "same person",
            &actor,
        )
        .unwrap();
        b.flush().unwrap();
        let (p, q) = (p.0, q.0);
        assert_eq!(both(&b, &format!("games where white id {p}")), ev(&["g0"]));
        assert_eq!(
            both(&b, &format!("games where player id {p}")),
            ev(&["g0", "g5"])
        );
        assert_eq!(
            both(&b, &format!("games where player id {p} with links")),
            ev(&["g0", "g2", "g5"])
        );
        assert_eq!(both(&b, &format!("games where white id {q}")), ev(&["g2"]));
        // Unknowns counted without certify (K14): wherever that side has no
        // attributed name, plus attributed versions still undecided (g2:
        // White is q, Black unattributed).
        let unknown = |text: &str| {
            let c = run(&b, &parse(text).unwrap(), &opts(false))
                .unwrap()
                .certificate
                .unwrap();
            assert!(c.unknown_how.starts_with("curation"), "{}", c.unknown_how);
            let r = run(&b, &parse(text).unwrap(), &opts(true))
                .unwrap()
                .certificate
                .unwrap();
            assert_eq!(c.unknown, r.unknown, "{text}: reference");
            c.unknown
        };
        assert_eq!(unknown(&format!("games where white id {p}")), Some(4));
        assert_eq!(unknown(&format!("games where player id {p}")), Some(4));
        assert_eq!(unknown(&format!("games where not black id {q}")), Some(5));
        // Combined with another predicate, an empty answer still counts
        // its unknown versions (K14), over the whole domain.
        let text = format!("games where white id {p} and black = \"Nobody, Z.\"");
        let c = run(&b, &parse(&text).unwrap(), &opts(false))
            .unwrap()
            .certificate
            .unwrap();
        let r = run(&b, &parse(&text).unwrap(), &opts(true))
            .unwrap()
            .certificate
            .unwrap();
        assert_eq!(c.empty, Some(true));
        assert_eq!((c.unknown, c.certainty), (r.unknown, "uncertain"));
        assert_eq!(c.unknown, Some(1));
        // Unattributed sides are unknown, not false.
        assert_eq!(
            both(&b, &format!("games where not white id {p}")),
            ev(&["g2"])
        );
        let e = run(
            &b,
            &parse(&format!("explain games where player id {p}")).unwrap(),
            &opts(false),
        )
        .unwrap()
        .plan
        .unwrap();
        assert_eq!((e.strategy.as_str(), e.candidates), ("index I03", 2));
        assert!(matches!(
            run(
                &b,
                &parse("games where white id 999").unwrap(),
                &opts(false)
            ),
            Err(VqlError::Invalid(_))
        ));
        let _ = std::fs::remove_dir_all(&root);
    }

    /// Q29 provenance and Q39 duplicates and links (G3): two sources, a
    /// game recorded in both (same moves), and a curated link.
    #[test]
    fn provenance_duplicates_and_links() {
        use gpv_core::curation::{Entity, LinkKind};
        let root = temp("provenance");
        Base::create(&root, [8; 16]).unwrap();
        let mut b = Base::open_writer(&root).unwrap();
        import(
            &mut b,
            b"[Event \"d0\"]\n[White \"A\"]\n[Black \"B\"]\n[Result \"*\"]\n\n1. e4 e5 2. Nf3 *\n\n\
[Event \"d1\"]\n[White \"A\"]\n[Black \"B\"]\n[Result \"*\"]\n\n1. d4 d5 *\n",
            "tour/round1.pgn",
        );
        import(
            &mut b,
            b"[Event \"d2\"]\n[White \"A.\"]\n[Black \"B.\"]\n[Result \"*\"]\n\n1. e4 e5 2. Nf3 *\n\n\
[Event \"d3\"]\n[White \"C\"]\n[Black \"D\"]\n[Result \"*\"]\n\n1. c4 *\n",
            "archive/all.pgn",
        );
        let game = |b: &Base, e: &str| {
            let p = run(
                b,
                &parse(&format!("games where event = \"{e}\"")).unwrap(),
                &opts(false),
            );
            gpv_core::catalog::GameId(p.unwrap().rows[0].game)
        };
        let actor = Actor {
            author: "curator".into(),
            reason: "vql".into(),
        };
        let (g1, g3) = (game(&b, "d1"), game(&b, "d3"));
        b.add_link(
            b.generation(),
            LinkKind::SameEncounter,
            Entity::Game(g1),
            Entity::Game(g3),
            None,
            "same encounter",
            &actor,
        )
        .unwrap();
        b.flush().unwrap();
        assert_eq!(
            both(&b, "games where source ~ \"round1\""),
            ev(&["d0", "d1"])
        );
        assert_eq!(
            both(&b, "games where source = \"archive/all.pgn\""),
            ev(&["d2", "d3"])
        );
        let archive = b
            .sources()
            .find(|s| s.meta.origin == "archive/all.pgn")
            .map(|s| s.id.0)
            .unwrap();
        assert_eq!(
            both(&b, &format!("games where source id {archive}")),
            ev(&["d2", "d3"])
        );
        assert_eq!(both(&b, "games where shares moves"), ev(&["d0", "d2"]));
        assert_eq!(both(&b, "games where linked"), ev(&["d1", "d3"]));
        assert_eq!(
            both(&b, "games where shares moves and source ~ \"archive\""),
            ev(&["d2"])
        );
        // Never unknown: `not` is the exact complement.
        assert_eq!(both(&b, "games where not linked"), ev(&["d0", "d2"]));
        let e = run(
            &b,
            &parse("explain games where source ~ \"round1\"").unwrap(),
            &opts(false),
        )
        .unwrap()
        .plan
        .unwrap();
        assert_eq!(e.candidates, 2, "targeted access by source");
        assert!(matches!(
            run(
                &b,
                &parse("games where source id 999").unwrap(),
                &opts(false)
            ),
            Err(VqlError::Invalid(_))
        ));
        // A GP-V-IR 0.1 query (no new predicate) is still read.
        let mut q = parse("games where event = \"d0\"").unwrap();
        q.vql = "0.1".into();
        assert_eq!(run(&b, &q, &opts(false)).unwrap().rows.len(), 1);
        let _ = std::fs::remove_dir_all(&root);
    }

    /// t0 and t3 share a move order, t1 and t2 transpose into the same
    /// position after four plies; t4 repeats the start three times; t5
    /// castles.
    const MOVES: &[u8] = b"[Event \"t0\"]\n[White \"A\"]\n[Black \"B\"]\n[Result \"*\"]\n\n1. d4 Nf6 2. c4 e6 3. Nc3 *\n\n\
[Event \"t1\"]\n[White \"A\"]\n[Black \"B\"]\n[Result \"*\"]\n\n1. c4 e6 2. d4 Nf6 3. Nc3 *\n\n\
[Event \"t2\"]\n[White \"A\"]\n[Black \"B\"]\n[Result \"*\"]\n\n1. d4 e6 2. c4 Nf6 3. Nc3 *\n\n\
[Event \"t3\"]\n[White \"A\"]\n[Black \"B\"]\n[Result \"*\"]\n\n1. d4 Nf6 2. c4 e6 3. Nc3 Bb4 *\n\n\
[Event \"t4\"]\n[White \"A\"]\n[Black \"B\"]\n[Result \"1/2-1/2\"]\n\n1. Nf3 Nf6 2. Ng1 Ng8 3. Nf3 Nf6 4. Ng1 Ng8 1/2-1/2\n\n\
[Event \"t5\"]\n[White \"A\"]\n[Black \"B\"]\n[Result \"*\"]\n\n1. e4 e5 2. Nf3 Nc6 3. Bc4 Bc5 4. O-O Nf6 *\n";

    const START: &str = "rnbqkbnr/pppppppp/8/8/8/8/PPPPPPPP/RNBQKBNR w KQkq - 0 1";

    /// Event, ply, move, continuation.
    type RowView = (String, Option<u16>, Option<String>, Option<Vec<String>>);

    fn rows_of(p: &Page) -> Vec<RowView> {
        p.rows
            .iter()
            .map(|r| (r.event.clone(), r.ply, r.san.clone(), r.line.clone()))
            .collect()
    }

    /// Runs a query both ways; rows, paths and counts must agree.
    fn page_both(b: &Base, text: &str) -> Page {
        let q = parse(text).unwrap_or_else(|e| panic!("{text}: {e}"));
        let planned = run(b, &q, &opts(false)).unwrap_or_else(|e| panic!("{text}: {e}"));
        let reference = run(b, &q, &opts(true)).unwrap();
        assert_eq!(planned.rows, reference.rows, "{text}");
        assert_eq!(planned.paths, reference.paths, "{text}");
        assert_eq!(
            (planned.count, planned.games),
            (reference.count, reference.games),
            "{text}"
        );
        planned
    }

    fn sans(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn moves_continuations_transpositions_and_repetitions() {
        let root = temp("moves");
        Base::create(&root, [9; 16]).unwrap();
        let mut b = Base::open_writer(&root).unwrap();
        import(&mut b, MOVES, "moves.pgn");
        let qgd = fen_after("d4 Nf6 c4 e6");
        let nc3 = fen_after("d4 Nf6 c4 e6 Nc3");

        // I02: a move, a contiguous sequence (shifted lists), castling.
        assert_eq!(both(&b, "games where move \"Bb4\""), ev(&["t3"]));
        assert_eq!(
            both(&b, "games where contains moves \"c4 e6\""),
            ev(&["t0", "t1", "t3"])
        );
        assert_eq!(both(&b, "games where move \"O-O\""), ev(&["t5"]));
        assert_eq!(both(&b, "games where move \"Kg1\""), ev(&["t5"]));
        let e = run(
            &b,
            &parse("explain games where contains moves \"c4 e6\"").unwrap(),
            &opts(false),
        )
        .unwrap()
        .plan
        .unwrap();
        assert_eq!((e.strategy.as_str(), e.candidates), ("index I02", 3));

        // Observed repetition (Q16).
        assert_eq!(both(&b, "games where repetition >= 3"), ev(&["t4"]));
        assert_eq!(both(&b, "games where repetition >= 4"), ev(&[]));

        // Moves from a position (transition), with continuations (G05).
        let p = page_both(&b, &format!("moves where position = fen \"{qgd}\""));
        assert_eq!(
            rows_of(&p),
            ["t0", "t1", "t2", "t3"]
                .iter()
                .map(|e| ((*e).to_string(), Some(4), Some("Nc3".to_string()), None))
                .collect::<Vec<_>>()
        );
        // Exactly two moves: only t3 has them.
        let p = page_both(
            &b,
            &format!("moves where position = fen \"{qgd}\" continue 2"),
        );
        assert_eq!(
            rows_of(&p),
            vec![(
                "t3".into(),
                Some(4),
                Some("Nc3".into()),
                Some(sans(&["Nc3", "Bb4"]))
            )]
        );
        // Up to two moves: every game, to its end.
        let p = page_both(
            &b,
            &format!("moves where position = fen \"{qgd}\" continue up to 2"),
        );
        let lines: Vec<Vec<String>> = p.rows.iter().map(|r| r.line.clone().unwrap()).collect();
        assert_eq!(
            lines,
            vec![
                sans(&["Nc3"]),
                sans(&["Nc3"]),
                sans(&["Nc3"]),
                sans(&["Nc3", "Bb4"])
            ]
        );
        // Occurrences with k = 0 include the final positions (FIN05);
        // with k = 1 only those followed by a move.
        let p = page_both(
            &b,
            &format!("count occurrences where position = fen \"{nc3}\" continue 0"),
        );
        assert_eq!((p.count, p.games), (Some(4), Some(4)));
        let p = page_both(
            &b,
            &format!("occurrences where position = fen \"{nc3}\" continue 1"),
        );
        assert_eq!(
            rows_of(&p),
            vec![("t3".into(), Some(5), None, Some(sans(&["Bb4"])))]
        );
        // Rows and games are counted apart (QL03).
        let p = page_both(&b, "count moves where move \"Nf6\"");
        assert_eq!((p.count, p.games), (Some(7), Some(6)));
        let p = page_both(&b, "moves where move \"O-O\"");
        assert_eq!(
            rows_of(&p),
            vec![("t5".into(), Some(6), Some("O-O".into()), None)]
        );
        // A row predicate refers to the row; others to the game.
        let p = page_both(&b, "moves where move \"Nf6\" and event = \"t4\"");
        let plies: Vec<Option<u16>> = p.rows.iter().map(|r| r.ply).collect();
        assert_eq!(plies, vec![Some(1), Some(5)]);

        // Transpositions (G06): three distinct paths, four occurrences.
        let p = page_both(
            &b,
            &format!("paths from fen \"{START}\" to fen \"{qgd}\" within 4"),
        );
        let got: Vec<(Vec<String>, u64, u64)> = p
            .paths
            .iter()
            .map(|r| (r.san.clone(), r.occurrences, r.games))
            .collect();
        assert_eq!(
            got,
            vec![
                (sans(&["d4", "Nf6", "c4", "e6"]), 2, 2),
                (sans(&["c4", "e6", "d4", "Nf6"]), 1, 1),
                (sans(&["d4", "e6", "c4", "Nf6"]), 1, 1),
            ]
        );
        assert_eq!(p.transposition, Some(true));
        // Too short: nothing, and no transposition.
        let p = page_both(
            &b,
            &format!("paths from fen \"{START}\" to fen \"{qgd}\" within 3"),
        );
        assert!(p.paths.is_empty());
        assert_eq!(p.transposition, Some(false));
        // One path repeated in one game is not a transposition.
        let nf6 = fen_after("Nf3 Nf6");
        let p = page_both(
            &b,
            &format!("paths from fen \"{START}\" to fen \"{nf6}\" within 6"),
        );
        let got: Vec<(Vec<String>, u64, u64)> = p
            .paths
            .iter()
            .map(|r| (r.san.clone(), r.occurrences, r.games))
            .collect();
        assert_eq!(got, vec![(sans(&["Nf3", "Nf6"]), 2, 1)]);
        assert_eq!(p.transposition, Some(false));
        // Paged by offset, on the pinned generation.
        let mut q = parse(&format!(
            "paths from fen \"{START}\" to fen \"{qgd}\" within 4 limit 2"
        ))
        .unwrap();
        let p1 = run(&b, &q, &opts(false)).unwrap();
        assert_eq!(p1.paths.len(), 2);
        q.after = p1.next.clone();
        let p2 = run(&b, &q, &opts(false)).unwrap();
        assert_eq!(p2.paths.len(), 1);
        assert_eq!(p2.next, None);
        let p = page_both(
            &b,
            &format!("count paths from fen \"{START}\" to fen \"{qgd}\" within 4"),
        );
        assert_eq!((p.count, p.games), (Some(3), Some(4)));

        // Refusals: no row predicate, cycles, bounds.
        for bad in [
            "moves where event = \"t0\"".to_string(),
            format!("paths from fen \"{START}\" to fen \"{START}\" within 4"),
            format!("paths from fen \"{START}\" to fen \"{qgd}\" within 41"),
            format!("moves where position = fen \"{qgd}\" continue 0"),
            "games where move \"Bb4\" continue 2".to_string(),
            "games where repetition >= 1".to_string(),
        ] {
            assert!(
                matches!(
                    run(&b, &parse(&bad).unwrap(), &opts(false)),
                    Err(VqlError::Invalid(_))
                ),
                "{bad}"
            );
        }

        // A whole-game purge removes its I02 rows: t3 is the only Bb4.
        let t3 = run(
            &b,
            &parse("games where event = \"t3\"").unwrap(),
            &opts(false),
        )
        .unwrap();
        let g3 = gpv_core::catalog::GameId(t3.rows[0].game);
        let sigs = |b: &Base| {
            let mut n = 0;
            b.index_scan(gpv_core::store::index::IX_SIG, |_, _| {
                n += 1;
                Ok(())
            })
            .unwrap();
            n
        };
        let before = sigs(&b);
        b.purge(
            b.generation(),
            &gpv_core::store::purge::PurgeRequest {
                mode: gpv_core::store::purge::PurgeMode::Anonymize,
                drop_elo: false,
                drop_timestamp: false,
                targets: vec![gpv_core::store::purge::PurgeTarget::Game(g3)],
                author: "op-1".into(),
            },
        )
        .unwrap();
        for sig in gpv_core::store::index::token_sigs("Bb4").unwrap() {
            let mut high = sig.to_vec();
            high.extend_from_slice(&[0xFF; 16]);
            assert!(
                b.index_range(gpv_core::store::index::IX_MOVE, &sig, &high)
                    .unwrap()
                    .is_empty()
            );
        }
        assert_eq!(both(&b, "games where move \"Bb4\""), ev(&[]));
        assert_eq!(sigs(&b), before - 1);
        assert_eq!(
            both(&b, "games where contains moves \"c4 e6\""),
            ev(&["t0", "t1"])
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    /// n0 Najdorf (English Attack), n1 QGD Exchange (Carlsbad for white),
    /// n2 Panov with an isolated queen pawn for white, n3 a rook ending
    /// from a FEN, n4 en passant available after 2...d5 and white castled.
    const NAMES: &[u8] = b"[Event \"n0\"]\n[White \"A\"]\n[Black \"B\"]\n[Result \"*\"]\n\n1. e4 c5 2. Nf3 d6 3. d4 cxd4 4. Nxd4 Nf6 5. Nc3 a6 6. Be3 e5 *\n\n\
[Event \"n1\"]\n[White \"A\"]\n[Black \"B\"]\n[Result \"*\"]\n\n1. d4 d5 2. c4 e6 3. Nc3 Nf6 4. cxd5 exd5 5. Bg5 c6 6. e3 *\n\n\
[Event \"n2\"]\n[White \"A\"]\n[Black \"B\"]\n[Result \"*\"]\n\n1. e4 c6 2. d4 d5 3. exd5 cxd5 4. c4 Nf6 5. Nc3 e6 6. Nf3 Be7 7. cxd5 Nxd5 *\n\n\
[Event \"n3\"]\n[White \"A\"]\n[Black \"B\"]\n[Result \"*\"]\n[SetUp \"1\"]\n[FEN \"r6k/8/8/8/8/8/4R3/4K3 w - - 0 1\"]\n\n1. Re7 Ra1+ 2. Kd2 *\n\n\
[Event \"n4\"]\n[White \"A\"]\n[Black \"B\"]\n[Result \"*\"]\n\n1. e4 Nf6 2. e5 d5 3. Nf3 Nc6 4. Bc4 e6 5. O-O *\n";

    #[test]
    fn named_openings_structures_and_full_patterns() {
        let root = temp("names");
        Base::create(&root, [9; 16]).unwrap();
        let mut b = Base::open_writer(&root).unwrap();
        import(&mut b, NAMES, "names.pgn");
        assert!(b.index_coverage().unwrap().sigs);

        // Opening names (Q08): reached, and classification (last named).
        assert_eq!(
            both(
                &b,
                "games where reaches opening = \"Sicilian Defense: Najdorf Variation\""
            ),
            ev(&["n0"])
        );
        assert_eq!(
            both(&b, "games where reaches opening ~ \"panov\""),
            ev(&["n2"])
        );
        assert_eq!(
            both(&b, "games where classification ~ \"najdorf\""),
            ev(&["n0"])
        );
        assert_eq!(
            both(
                &b,
                "games where classification = \"Sicilian Defense: Najdorf Variation\""
            ),
            ev(&[])
        );
        assert_eq!(
            both(&b, "games where classification eco in \"B90\"..\"B99\""),
            ev(&["n0"])
        );
        assert_eq!(
            both(&b, "games where classification eco ~ \"B1\""),
            ev(&["n2"])
        );
        assert_eq!(
            both(
                &b,
                "games where classification ~ \"queen's gambit declined\""
            ),
            ev(&["n1"])
        );
        let e = run(
            &b,
            &parse("explain games where reaches opening ~ \"najdorf\"").unwrap(),
            &opts(false),
        )
        .unwrap()
        .plan
        .unwrap();
        assert_eq!(e.strategy, "index I01");
        assert!(
            e.library
                .unwrap()
                .contains("lichess-org/chess-openings@48a8c0e")
        );

        // Pawn structures (Q11), for either side by default.
        assert_eq!(
            both(&b, "games where reaches structure \"Carlsbad\""),
            ev(&["n1"])
        );
        assert_eq!(
            both(&b, "games where structure \"Carlsbad\" for black"),
            ev(&[])
        );
        assert_eq!(
            both(&b, "games where structure \"IQP\" for white"),
            ev(&["n2"])
        );
        assert_eq!(
            both(
                &b,
                "games where structure \"isolated queen pawn\" for black"
            ),
            ev(&[])
        );
        let p = run(
            &b,
            &parse("count occurrences where reaches structure \"Carlsbad\"").unwrap(),
            &opts(false),
        )
        .unwrap();
        assert_eq!((p.count, p.games), (Some(1), Some(1)));
        let e = run(
            &b,
            &parse("explain games where structure \"Carlsbad\"").unwrap(),
            &opts(false),
        )
        .unwrap()
        .plan
        .unwrap();
        assert_eq!((e.strategy.as_str(), e.candidates), ("index I07", 1));
        assert!(e.library.unwrap().contains("gpv-structures 1"));

        // Full partial position (FIN06): side to move, castling, en
        // passant, forbidden squares, counts; material.
        assert_eq!(
            both(&b, "games where reaches material \"KRkr\""),
            ev(&["n3"])
        );
        assert_eq!(
            both(
                &b,
                "games where reaches pattern { count white R = 1; count black R = 1; count white Q = 0 }"
            ),
            ev(&["n3"])
        );
        assert_eq!(
            both(&b, "games where reaches pattern { ep on d6 }"),
            ev(&["n4"])
        );
        assert_eq!(
            both(
                &b,
                "games where reaches pattern { white P on e5; to move black }"
            ),
            ev(&["n4"])
        );
        assert_eq!(
            both(&b, "games where reaches pattern { castling = \"kq\" }"),
            ev(&["n4"])
        );
        assert_eq!(
            both(&b, "games where reaches pattern { castling lacks \"K\" }"),
            ev(&["n3", "n4"])
        );
        assert_eq!(
            both(
                &b,
                "games where reaches pattern { white P on d4; no white P on file e }"
            ),
            ev(&["n2"])
        );
        // Rows: the position of the row.
        let p = run(
            &b,
            &parse("occurrences where reaches pattern { ep on d6 }").unwrap(),
            &opts(false),
        )
        .unwrap();
        let plies: Vec<(String, Option<u16>)> =
            p.rows.iter().map(|r| (r.event.clone(), r.ply)).collect();
        assert_eq!(plies, vec![("n4".to_string(), Some(4))]);
        let p = page_both(&b, "moves where reaches material \"KRkr\"");
        assert_eq!(p.rows.len(), 3);

        // Refusals.
        for bad in [
            "games where reaches structure \"nope\"",
            "games where reaches opening = \"No Such Opening\"",
            "games where reaches pattern { ep on d4 }",
            "games where reaches pattern { castling has \"-\" }",
            "games where reaches pattern { to move white; to move black }",
        ] {
            assert!(
                matches!(
                    run(&b, &parse(bad).unwrap(), &opts(false)),
                    Err(VqlError::Invalid(_))
                ),
                "{bad}"
            );
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    /// v0 has analysis: 2. Bc4 Nf6 instead of 2. Nf3, and inside it
    /// 2... Bc5 3. Qh5 instead of 2... Nf6. v1 plays 2. Bc4 in its main
    /// line. v2 has no ratings.
    const VARS: &[u8] = b"[Event \"v0\"]\n[White \"A\"]\n[Black \"B\"]\n[Date \"2001.01.01\"]\n[WhiteElo \"2700\"]\n[BlackElo \"2600\"]\n[Annotator \"Ann\"]\n[Result \"*\"]\n\n1. e4 e5 2. Nf3 (2. Bc4 Nf6 (2... Bc5 3. Qh5)) 2... Nc6 3. Bb5 *\n\n\
[Event \"v1\"]\n[White \"A\"]\n[Black \"B\"]\n[Date \"2005.01.01\"]\n[WhiteElo \"2600\"]\n[BlackElo \"2700\"]\n[Result \"*\"]\n\n1. e4 e5 2. Bc4 Nc6 *\n\n\
[Event \"v2\"]\n[White \"A\"]\n[Black \"B\"]\n[Result \"*\"]\n\n1. d4 d5 *\n";

    #[test]
    fn analysis_variations_are_a_separate_domain() {
        let root = temp("vars");
        Base::create(&root, [9; 16]).unwrap();
        let mut b = Base::open_writer(&root).unwrap();
        import(&mut b, VARS, "vars.pgn");
        assert!(b.index_coverage().unwrap().vars);
        let bc5 = fen_after("e4 e5 Bc4 Bc5");
        let bc4 = fen_after("e4 e5 Bc4");
        let e5 = fen_after("e4 e5");

        // AT49: only in a variation; in both.
        let q = |scope: &str, fen: &str| format!("games {scope} where position = fen \"{fen}\"");
        assert_eq!(both(&b, &q("", &bc5)), ev(&[]));
        assert_eq!(both(&b, &q("in variations", &bc5)), ev(&["v0"]));
        assert_eq!(both(&b, &q("in game", &bc4)), ev(&["v1"]));
        assert_eq!(both(&b, &q("in variations", &bc4)), ev(&["v0"]));
        assert_eq!(both(&b, &q("in all", &bc4)), ev(&["v0", "v1"]));
        let e = run(
            &b,
            &parse(&format!("explain {}", q("in variations", &bc5))).unwrap(),
            &opts(false),
        )
        .unwrap()
        .plan
        .unwrap();
        assert_eq!((e.strategy.as_str(), e.candidates), ("index I06", 1));

        // Rows carry their origin and location.
        let p = page_both(
            &b,
            &format!("occurrences in variations where position = fen \"{bc5}\""),
        );
        let r = &p.rows[0];
        assert_eq!(p.rows.len(), 1);
        assert_eq!(
            (r.event.as_str(), r.ply, r.origin.as_deref()),
            ("v0", Some(4), Some("variation"))
        );
        let loc = r.variation.clone().unwrap();
        assert_eq!(
            (loc.rank, loc.path.clone(), loc.start_ply),
            (2, vec![1, 2], 3)
        );
        let p = page_both(
            &b,
            &format!("occurrences in all where position = fen \"{bc4}\" continue 1"),
        );
        #[allow(clippy::type_complexity)]
        let got: Vec<(String, Option<u16>, Option<String>, Option<Vec<String>>)> = p
            .rows
            .iter()
            .map(|r| (r.event.clone(), r.ply, r.origin.clone(), r.line.clone()))
            .collect();
        assert_eq!(
            got,
            vec![
                (
                    "v0".into(),
                    Some(3),
                    Some("variation".into()),
                    Some(sans(&["Nf6"]))
                ),
                (
                    "v1".into(),
                    Some(3),
                    Some("game".into()),
                    Some(sans(&["Nc6"]))
                ),
            ]
        );
        // Transitions: the move a variation plays instead.
        let p = page_both(&b, &format!("moves in all where position = fen \"{e5}\""));
        let got: Vec<(String, Option<String>, Option<String>)> = p
            .rows
            .iter()
            .map(|r| (r.event.clone(), r.san.clone(), r.origin.clone()))
            .collect();
        assert_eq!(
            got,
            vec![
                ("v0".into(), Some("Nf3".into()), Some("game".into())),
                ("v0".into(), Some("Bc4".into()), Some("variation".into())),
                ("v1".into(), Some("Bc4".into()), Some("game".into())),
            ]
        );
        // The annotator is a filter like any tag.
        assert_eq!(
            both(
                &b,
                &format!(
                    "games in variations where position = fen \"{bc4}\" and tag \"Annotator\" = \"Ann\""
                )
            ),
            ev(&["v0"])
        );

        // Reference games: mean rating, then most recent.
        assert_eq!(both(&b, "games order by elo"), ev(&["v1", "v0", "v2"]));

        for bad in [
            "games in variations where move \"Bc4\"".to_string(),
            "occurrences in variations where white = \"A\"".to_string(),
            format!(
                "games in variations where position = fen \"{bc4}\" and reaches pattern {{ white B on c4 }}"
            ),
        ] {
            assert!(
                matches!(
                    run(&b, &parse(&bad).unwrap(), &opts(false)),
                    Err(VqlError::Invalid(_))
                ),
                "{bad}"
            );
        }
        let _ = std::fs::remove_dir_all(&root);
    }
}

/// S4: the metadata read from the tags alone (no trajectory, no
/// observation) gives exactly the fields the predicates read from it —
/// names and mentions, result, date — on every version of the test
/// corpora. Rating and nature, which need more, are not taken from it.
#[cfg(test)]
mod s4_tag_meta {
    use gpv_core::catalog::{ImportPolicy, SourceMeta};
    use gpv_core::pgn::game::{IllegalMovePolicy, ParseOptions};
    use gpv_core::store::{Base, StorePolicy};

    const CORPORA: &[(&str, &[u8])] = &[
        (
            "contract.pgn",
            include_bytes!("../../../tests/fixtures/contract.pgn"),
        ),
        (
            "edge.pgn",
            include_bytes!("../../../tests/fixtures/scid/edge.pgn"),
        ),
        (
            "fixture.pgn",
            include_bytes!("../../../tests/oracle/gtp-0.2.0/fixture.pgn"),
        ),
        (
            "partial.pgn",
            include_bytes!("../../../tests/oracle/gtp-0.2.0/partial.pgn"),
        ),
        (
            "fenstd.pgn",
            include_bytes!("../../../tests/fixtures/scid/fenstd.pgn"),
        ),
    ];

    #[test]
    fn tag_meta_matches_full_meta_on_its_fields() {
        let dir = std::env::temp_dir().join(format!("gpv-tagmeta-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        Base::create(&dir, [7; 16]).unwrap();
        let mut b = Base::open_writer(&dir).unwrap();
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
        for (name, bytes) in CORPORA {
            let meta = SourceMeta {
                origin: (*name).into(),
                ..SourceMeta::default()
            };
            b.import(*bytes, meta, &policy).unwrap();
        }
        b.flush().unwrap();
        let ids = b.version_ids().unwrap();
        assert!(ids.len() > 15, "{} versions", ids.len());
        for id in ids {
            let v = b.version(id).unwrap().unwrap();
            let full = b.version_meta(&v).unwrap();
            let tags = b.version_tag_meta(&v);
            let fields = |m: &gpv_core::meta::GameMeta| {
                format!(
                    "{:?} {:?} {:?} {:?}",
                    m.white.mentions, m.black.mentions, m.result, m.date
                )
            };
            assert_eq!(fields(&full), fields(&tags), "version {}", id.0);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// S4: the unfiltered count reads `game_versions` only; it must give the
/// reference interpreter's count and distinct games when a game has several
/// versions (a correction activated, another not) and a game is retired.
#[cfg(test)]
mod s4_count {
    use gpv_core::catalog::{ImportPolicy, SourceMeta};
    use gpv_core::curation::Actor;
    use gpv_core::store::{Base, StorePolicy};
    use gpv_core::vql::exec::{Options, run};
    use gpv_core::vql::parse;

    const CORPUS: &[u8] =
        b"[Event \"a\"]\n[White \"A\"]\n[Black \"B\"]\n[Result \"1-0\"]\n\n1. e4 e5 2. Nf3 *\n\n\
[Event \"b\"]\n[White \"C\"]\n[Black \"D\"]\n[Result \"0-1\"]\n\n1. d4 d5 *\n\n\
[Event \"c\"]\n[White \"E\"]\n[Black \"F\"]\n[Result \"*\"]\n\n1. c4 *\n\n\
[Event \"d\"]\n[White \"G\"]\n[Black \"H\"]\n[Result \"1/2-1/2\"]\n\n1. Nf3 *\n";
    const FIX: &[u8] =
        b"[Event \"a\"]\n[White \"A\"]\n[Black \"B\"]\n[Result \"1-0\"]\n\n1. e4 e5 2. Nf3 Nc6 *\n";

    fn meta(origin: &str) -> SourceMeta {
        SourceMeta {
            origin: origin.into(),
            ..SourceMeta::default()
        }
    }

    fn counts(b: &Base, reference: bool) -> (u64, u64) {
        let q = parse("count games").unwrap();
        let p = run(
            b,
            &q,
            &Options {
                reference,
                ..Options::default()
            },
        )
        .unwrap();
        (p.count.unwrap(), p.games.unwrap())
    }

    fn strategy(b: &Base) -> String {
        let q = parse("explain count games").unwrap();
        run(b, &q, &Options::default())
            .unwrap()
            .plan
            .unwrap()
            .strategy
    }

    #[test]
    fn unfiltered_count_equals_the_reference() {
        let dir = std::env::temp_dir().join(format!("gpv-s4count-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        Base::create(&dir, [8; 16]).unwrap();
        let mut b = Base::open_writer(&dir).unwrap();
        b.import(CORPUS, meta("c.pgn"), &StorePolicy::default())
            .unwrap();
        b.flush().unwrap();
        let actor = Actor {
            author: "op-1".into(),
            reason: "S4".into(),
        };
        let ids = b.version_ids().unwrap();
        let game = |i: usize| b.version(ids[i]).unwrap().unwrap().game;
        let (g0, g1, g2) = (game(0), game(1), game(2));
        let policy = ImportPolicy::default();
        // g0: a correction activated (two versions, the new one active).
        let at = b.generation();
        b.import_correction(
            at,
            g0,
            ids[0],
            FIX,
            meta("fix-a.pgn"),
            &policy,
            true,
            &actor,
        )
        .unwrap();
        // g1: a correction not activated (two versions, the old one active).
        let at = b.generation();
        b.import_correction(
            at,
            g1,
            ids[1],
            FIX,
            meta("fix-b.pgn"),
            &policy,
            false,
            &actor,
        )
        .unwrap();
        // g2: retired (no active version).
        let at = b.generation();
        b.retire_game(at, g2, &actor).unwrap();
        let fast = counts(&b, false);
        let reference = counts(&b, true);
        assert_eq!(strategy(&b), "count from game_versions");
        assert_eq!(fast, reference);
        assert_eq!(fast, (3, 3)); // a (corrected), b, d
        // The same once reopened from disk.
        drop(b);
        let b = Base::open(&dir).unwrap();
        assert_eq!(counts(&b, false).0, counts(&b, true).0);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// S4: a count whose filter reads only the result, the date, the ratings
/// and the plies is decided on `ix_fact`, without reading the versions; it
/// must give the reference interpreter's counts, distinct games and unknown
/// versions, on cut games, partial dates, corrections and a retired game.
#[cfg(test)]
mod s4_facts {
    use gpv_core::catalog::{ImportPolicy, SourceMeta};
    use gpv_core::curation::Actor;
    use gpv_core::pgn::game::{IllegalMovePolicy, ParseOptions};
    use gpv_core::store::index::Fact;
    use gpv_core::store::{Base, StorePolicy};
    use gpv_core::vql::exec::{Options, run};
    use gpv_core::vql::parse;

    const CORPORA: &[(&str, &[u8])] = &[
        (
            "contract.pgn",
            include_bytes!("../../../tests/fixtures/contract.pgn"),
        ),
        (
            "edge.pgn",
            include_bytes!("../../../tests/fixtures/scid/edge.pgn"),
        ),
        (
            "fixture.pgn",
            include_bytes!("../../../tests/oracle/gtp-0.2.0/fixture.pgn"),
        ),
        (
            "partial.pgn",
            include_bytes!("../../../tests/oracle/gtp-0.2.0/partial.pgn"),
        ),
        (
            "fenstd.pgn",
            include_bytes!("../../../tests/fixtures/scid/fenstd.pgn"),
        ),
    ];
    const FIX: &[u8] =
        b"[Event \"fix\"]\n[White \"A\"]\n[Black \"B\"]\n[Result \"0-1\"]\n[Date \"2001.??.??\"]\n\n1. e4 e5 2. Nf3 Nc6 *\n";
    const FIX2: &[u8] =
        b"[Event \"fix2\"]\n[White \"C\"]\n[Black \"D\"]\n[Result \"1-0\"]\n\n1. d4 d5 2. c4 *\n";

    const QUERIES: &[&str] = &[
        "count games where plies > 0",
        "count games where plies < 10",
        "count games where plies >= 20 and result = \"1-0\"",
        "count games where not plies > 30",
        "count games where plies != 31",
        "count games where result = \"1/2-1/2\" or elo.white >= 2500",
        "count games where date certain in 1990..2010",
        "count games where date possible in 2000..2020 and not result = \"0-1\"",
        "count games where elo.black < 2400 or plies = 0",
        "count games where result = \"*\"",
    ];

    fn meta(origin: &str) -> SourceMeta {
        SourceMeta {
            origin: origin.into(),
            ..SourceMeta::default()
        }
    }

    fn answer(
        b: &Base,
        q: &str,
        reference: bool,
        fact_pass: Option<bool>,
    ) -> (u64, u64, Option<u64>, String) {
        let p = run(
            b,
            &parse(&format!("explain {q}")).unwrap(),
            &Options {
                reference,
                fact_pass,
                list_unknown: true,
                ..Options::default()
            },
        )
        .unwrap();
        (
            p.count.unwrap(),
            p.games.unwrap(),
            p.certificate.unwrap().unknown,
            p.plan.unwrap().reason,
        )
    }

    #[test]
    fn fact_counts_equal_the_reference() {
        let dir = std::env::temp_dir().join(format!("gpv-s4facts-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        Base::create(&dir, [9; 16]).unwrap();
        let mut b = Base::open_writer(&dir).unwrap();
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
        for (name, bytes) in CORPORA {
            b.import(*bytes, meta(name), &policy).unwrap();
        }
        b.flush().unwrap();
        let ids = b.version_ids().unwrap();
        assert!(ids.iter().any(|v| b.version(*v).unwrap().unwrap().partial));
        // The facts are those the record gives.
        for &id in &ids {
            let v = b.version(id).unwrap().unwrap();
            let plies = b.trajectory(v.trajectory).unwrap().unwrap().moves.len();
            let expected = Fact::of(&v, &b.version_meta(&v).unwrap(), plies);
            assert_eq!(b.fact(id).unwrap(), Some(expected), "version {}", id.0);
            assert_eq!(Fact::decode(&expected.encode()).unwrap(), expected);
        }
        // Read together (K13), they are the same, ids absent included.
        let mut asked = ids.clone();
        asked.push(gpv_core::catalog::VersionId(
            ids.iter().map(|v| v.0).max().unwrap_or(0) + 1000,
        ));
        let together = b.facts_sorted(&asked).unwrap();
        for (v, f) in asked.iter().zip(&together) {
            assert_eq!(*f, b.fact(*v).unwrap(), "version {}", v.0);
        }
        assert!(b.facts_sorted(&[ids[1], ids[0]]).is_err());
        // A correction activated, another not, a game retired.
        let actor = Actor {
            author: "op-1".into(),
            reason: "S4".into(),
        };
        let game = |i: usize| b.version(ids[i]).unwrap().unwrap().game;
        let (g0, g1, g2) = (game(0), game(1), game(2));
        let ip = ImportPolicy::default();
        for (g, v, fix, active) in [(g0, ids[0], FIX, true), (g1, ids[1], FIX2, false)] {
            let at = b.generation();
            b.import_correction(at, g, v, fix, meta("fix.pgn"), &ip, active, &actor)
                .unwrap();
        }
        let at = b.generation();
        b.retire_game(at, g2, &actor).unwrap();
        let mut nonzero = 0;
        for q in QUERIES {
            let reference = answer(&b, q, true, None);
            assert!(!reference.3.contains("ix_fact"), "{q}");
            // One pass over the table, one lookup per candidate, and the
            // choice of the estimate.
            for pass in [Some(true), Some(false), None] {
                let fast = answer(&b, q, false, pass);
                // Left to the estimate, a broad filter may be decided on
                // the column tables (K20) instead.
                assert!(
                    fast.3.contains("ix_fact")
                        || (pass.is_none() && fast.3.contains("column tables")),
                    "{q}: {}",
                    fast.3
                );
                assert_eq!(
                    (fast.0, fast.1, fast.2),
                    (reference.0, reference.1, reference.2),
                    "{q} {pass:?}"
                );
            }
            if reference.0 > 0 {
                nonzero += 1;
            }
        }
        assert!(nonzero >= 7, "{nonzero} queries match something");
        // A filter on something else is not decided on the facts.
        let other = answer(
            &b,
            "count games where white = \"A\" and plies > 0",
            false,
            None,
        );
        assert!(!other.3.contains("ix_fact"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// K20: counts and pages decided on the column tables (facts, names,
    /// indexed tags) equal the reference interpreter's, with their unknown
    /// versions; after a purge (rows and names leave the blocks) and a
    /// compaction; and on a base whose columns a reindex built.
    #[test]
    fn column_answers_equal_the_reference() {
        const COLUMN_QUERIES: &[&str] = &[
            "count games where white = \"A\" or black = \"B\"",
            // K26: names every block signature refuses, under negation
            // and with a fact.
            "count games where not player = \"Nobody, Ever\"",
            "count games where black = \"Nobody, Ever\" or elo.white >= 2900",
            "games where not white = \"Nobody, Ever\" and plies >= 1 limit 100",
            "count games where player ~ \"a\" and not result = \"0-1\"",
            "count games where event ~ \"fix\" or plies > 30",
            "count games where event = \"fix\" and elo.white >= 1000",
            "count games where site ~ \"?\" or not black ~ \"z\"",
            "count games where opening ~ \"sicilian\" or eco = \"B20\"",
            "count games where date possible in 1900..2030 and white ~ \"e\"",
            "count games where not (player ~ \"x\" or round = \"1\")",
            "count games where result = \"1-0\" and (event ~ \"o\" or elo.black < 2600)",
            "games where white ~ \"a\" or event ~ \"f\" limit 100",
            "games where not player ~ \"q\" and plies >= 1 limit 100",
            "games where date certain in 1990..2010 or eco ~ \"c\" limit 100",
            "count games where white ~ \"unal cagri\" or player ~ \"RETI\"",
            "count games where site ~ \"test\" and round = \"1\"",
            "games where player = \"Alpha, A\" or event = \"abi\" limit 100",
            // K21: moves.
            "count games where contains moves \"e4 e5\"",
            "count games where contains moves \"Nf3\" then \"O-O\"",
            "count games where contains moves \"Nxf3\" or contains moves \"exd5\"",
            "count games where line \"e4 e5 Nf3\" or line \"d4\"",
            "count games where move \"e8=Q\" or move \"Kg1\" or move \"0-0-0\"",
            "count games where not contains moves \"Bb5\" and result = \"1-0\"",
            "count games where contains moves \"e2e4\" and not line \"e4 c5\"",
            "games where contains moves \"Nc6\" or line \"e4\" limit 100",
            "games where move \"Qh5\" or event ~ \"mate\" limit 100",
            // K23: classification and material.
            "count games where classification eco ~ \"C\"",
            "count games where classification ~ \"sicilian\" or classification eco = \"A00\"",
            "count games where not classification eco in \"B00\"..\"B99\" and result = \"1-0\"",
            "count games where reaches material \"KQRRBBNNPPPPPPPPkqrrbbnnpppppppp\"",
            "count games where reaches material \"KRPkr\" or reaches material \"Kk\"",
            "count games where not material \"KQRRBBNNPPPPPPPkqrrbbnnpppppppp\" and plies > 10",
            "games where classification ~ \"gambit\" or reaches material \"KQkq\" limit 100",
        ];
        fn check(b: &Base, when: &str) -> usize {
            let mut nonzero = 0;
            for q in COLUMN_QUERIES {
                let go = |reference: bool, columns: Option<bool>| {
                    let p = run(
                        b,
                        &parse(&format!("explain {q}")).unwrap(),
                        &Options {
                            reference,
                            columns,
                            list_unknown: true,
                            seed: Some(7),
                            ..Options::default()
                        },
                    )
                    .unwrap_or_else(|e| panic!("{when}: {q}: {e}"));
                    let rows: Vec<u64> = p.rows.iter().map(|r| r.version).collect();
                    let c = p.certificate.unwrap();
                    (
                        (
                            p.count,
                            p.games,
                            rows,
                            c.unknown,
                            c.unknown_versions,
                            c.empty,
                        ),
                        p.plan.unwrap().reason,
                    )
                };
                let (reference, _) = go(true, None);
                let (fast, reason) = go(false, Some(true));
                assert!(reason.contains("column tables"), "{when}: {q}: {reason}");
                assert_eq!(fast, reference, "{when}: {q}");
                let (former, _) = go(false, Some(false));
                assert_eq!(former, reference, "{when}: {q} (former path)");
                if reference.0.unwrap_or(reference.2.len() as u64) > 0 {
                    nonzero += 1;
                }
            }
            nonzero
        }
        let dir = std::env::temp_dir().join(format!("gpv-k20-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        Base::create(&dir, [11; 16]).unwrap();
        let mut b = Base::open_writer(&dir).unwrap();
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
        for (name, bytes) in CORPORA {
            b.import(*bytes, meta(name), &policy).unwrap();
            b.flush().unwrap();
        }
        assert!(b.has_columns());
        // K22: the level of verification, from the options or the query.
        {
            use gpv_core::vql::Verify;
            let q = "count games where contains moves \"e4\" and elo.white >= 1000";
            let at = |text: &str, verify: Verify| {
                let p = run(
                    &b,
                    &parse(text).unwrap(),
                    &Options {
                        verify,
                        columns: Some(true),
                        seed: Some(3),
                        ..Options::default()
                    },
                )
                .unwrap_or_else(|e| panic!("{text}: {e}"));
                (p.count, p.certificate.unwrap())
            };
            let (n, sample) = at(q, Verify::Sample);
            assert_eq!(sample.verification, "sample");
            assert!(sample.sample.confirmed > 0, "{sample:?}");
            let (n0, none) = at(q, Verify::None);
            assert_eq!((n0, none.unknown), (n, sample.unknown));
            assert_eq!(none.verification, "none");
            assert_eq!((none.sample.checked, none.sample.confirmed), (0, 0));
            assert!(none.verdict.contains("not verified"), "{}", none.verdict);
            let (nf, full) = at(q, Verify::Full);
            assert_eq!((nf, full.unknown), (n, sample.unknown));
            assert_eq!((full.verification, full.certified), ("full", Some(true)));
            // The query's clause wins over the option.
            let (_, c) = at(&format!("{q} verify none"), Verify::Full);
            assert_eq!((c.verification, c.certified), ("none", None));
            let (_, c) = at(&format!("{q} verify full"), Verify::None);
            assert_eq!((c.verification, c.certified), ("full", Some(true)));
            assert!(parse(&format!("{q} verify all")).is_err());
            let ir = serde_json::to_string(&parse(&format!("{q} verify sample")).unwrap()).unwrap();
            assert!(ir.contains("\"verify\":\"sample\""), "{ir}");
        }
        let ids = b.version_ids().unwrap();
        let actor = Actor {
            author: "op-1".into(),
            reason: "K20".into(),
        };
        let game = |i: usize| b.version(ids[i]).unwrap().unwrap().game;
        let (g0, g1, g2) = (game(0), game(1), game(2));
        let ip = ImportPolicy::default();
        for (g, v, fix, active) in [(g0, ids[0], FIX, true), (g1, ids[1], FIX2, false)] {
            let at = b.generation();
            b.import_correction(at, g, v, fix, meta("fix.pgn"), &ip, active, &actor)
                .unwrap();
        }
        let at = b.generation();
        b.retire_game(at, g2, &actor).unwrap();
        let n = check(&b, "imported");
        assert!(n >= 8, "{n} queries match something");

        // Compacted: same answers.
        b.compact(None).unwrap();
        check(&b, "compacted");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// S4: counts answered from the pre-aggregated totals (`ix_agg`) equal the
/// reference interpreter's, right after the build, after imports,
/// corrections and a retirement (brought up to date exactly), after a new
/// build, and not used after a purge.
#[cfg(test)]
mod s4_aggregates {
    use gpv_core::catalog::{ImportPolicy, SourceMeta};
    use gpv_core::curation::{Actor, Color};
    use gpv_core::pgn::game::{IllegalMovePolicy, ParseOptions};
    use gpv_core::store::purge::{PurgeMode, PurgeRequest, PurgeTarget};
    use gpv_core::store::{Base, StorePolicy};
    use gpv_core::vql::exec::{Options, run};
    use gpv_core::vql::parse;

    const CORPORA: &[(&str, &[u8])] = &[
        (
            "contract.pgn",
            include_bytes!("../../../tests/fixtures/contract.pgn"),
        ),
        (
            "edge.pgn",
            include_bytes!("../../../tests/fixtures/scid/edge.pgn"),
        ),
        (
            "partial.pgn",
            include_bytes!("../../../tests/oracle/gtp-0.2.0/partial.pgn"),
        ),
        (
            "fenstd.pgn",
            include_bytes!("../../../tests/fixtures/scid/fenstd.pgn"),
        ),
    ];
    /// Published after the build (fewer than a quarter of the base, so the
    /// totals stay in use).
    const LATER: &[u8] = b"[Event \"l1\"]\n[White \"P\"]\n[Black \"Q\"]\n[Result \"1-0\"]\n[WhiteElo \"2600\"]\n[BlackElo \"2380\"]\n[Date \"2005.03.01\"]\n\n1. e4 c5 2. Nf3 d6 3. d4 cxd4 1-0\n\n\
[Event \"l2\"]\n[White \"R\"]\n[Black \"S\"]\n[Result \"1/2-1/2\"]\n\n1. c4 e5 1/2-1/2\n\n\
[Event \"l3\"]\n[White \"T\"]\n[Black \"U\"]\n[Result \"*\"]\n[Date \"19??.??.??\"]\n\n1. g3 *\n";
    const FIX: &[u8] =
        b"[Event \"fix\"]\n[White \"A\"]\n[Black \"B\"]\n[Result \"0-1\"]\n[WhiteElo \"2550\"]\n[Date \"2001.??.??\"]\n\n1. e4 e5 2. Nf3 Nc6 *\n";
    const FIX2: &[u8] =
        b"[Event \"fix2\"]\n[White \"C\"]\n[Black \"D\"]\n[Result \"1-0\"]\n\n1. d4 d5 2. c4 *\n";

    /// Read by a grouping.
    const COVERED: &[&str] = &[
        "count games",
        "count games where plies > 0",
        "count games where plies >= 20 and result = \"1-0\"",
        "count games where not plies > 30",
        "count games where result = \"*\"",
        "count games where elo.white >= 2500",
        "count games where elo.black < 2400 or result = \"1-0\"",
        "count games where date certain in 1990..2010",
        "count games where date possible in 2000..2020 and not result = \"0-1\"",
        "count games where elo.white >= 2500 and elo.black >= 2500",
        "count games where elo.white = 2550",
    ];
    /// Read by no grouping: the facts.
    const OTHER: &[&str] = &["count games where plies > 10 and elo.white >= 2000"];
    /// Bounds inside a rating band: the totals answer only if no cell of
    /// the corpus is cut by them.
    const BAND: &[&str] = &[
        "count games where elo.white > 2500 and elo.black >= 2501",
        "count games where elo.white >= 2510 and elo.black >= 2490",
    ];

    fn meta(origin: &str) -> SourceMeta {
        SourceMeta {
            origin: origin.into(),
            ..SourceMeta::default()
        }
    }

    fn answer(b: &Base, q: &str, reference: bool) -> (u64, u64, Option<u64>, String) {
        let p = run(
            b,
            &parse(&format!("explain {q}")).unwrap(),
            &Options {
                reference,
                ..Options::default()
            },
        )
        .unwrap();
        (
            p.count.unwrap(),
            p.games.unwrap(),
            p.certificate.unwrap().unknown,
            p.plan.unwrap().reason,
        )
    }

    /// Every query equals the reference; `totals`: whether the covered ones
    /// are read from the totals.
    fn check(b: &Base, totals: bool, stage: &str) {
        for q in COVERED.iter().chain(OTHER).chain(BAND) {
            let fast = answer(b, q, false);
            let reference = answer(b, q, true);
            assert_eq!(
                (fast.0, fast.1, fast.2),
                (reference.0, reference.1, reference.2),
                "{stage}: {q}"
            );
            let used = fast.3.contains("pre-aggregated");
            if !BAND.contains(q) {
                let expected = totals && COVERED.contains(q);
                assert_eq!(used, expected, "{stage}: {q}: {}", fast.3);
            }
        }
    }

    #[test]
    fn totals_equal_the_reference() {
        let dir = std::env::temp_dir().join(format!("gpv-s4agg-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        Base::create(&dir, [10; 16]).unwrap();
        let mut b = Base::open_writer(&dir).unwrap();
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
        for (name, bytes) in CORPORA {
            b.import(*bytes, meta(name), &policy).unwrap();
        }
        b.flush().unwrap();
        check(&b, false, "no build");
        let r = b.build_aggregates().unwrap();
        assert!(r.snapshot.cells > 0 && r.snapshot.versions > 10);
        check(&b, true, "built");

        // Since the build: imports, a correction activated, another not, a
        // game retired.
        let ids = b.version_ids().unwrap();
        b.import(LATER, meta("later.pgn"), &policy).unwrap();
        b.flush().unwrap();
        let actor = Actor {
            author: "op-1".into(),
            reason: "S4".into(),
        };
        let game = |i: usize| b.version(ids[i]).unwrap().unwrap().game;
        let (g0, g1, g2) = (game(0), game(1), game(2));
        let ip = ImportPolicy::default();
        for (g, v, fix, active) in [(g0, ids[0], FIX, true), (g1, ids[1], FIX2, false)] {
            let at = b.generation();
            b.import_correction(at, g, v, fix, meta("fix.pgn"), &ip, active, &actor)
                .unwrap();
        }
        let at = b.generation();
        b.retire_game(at, g2, &actor).unwrap();
        check(&b, true, "changed since the build");

        // A new build, then reopened from disk.
        b.build_aggregates().unwrap();
        check(&b, true, "rebuilt");
        drop(b);
        let b = Base::open(&dir).unwrap();
        check(&b, true, "reopened");
        drop(b);

        // A purge invalidates the build: the facts answer.
        let mut b = Base::open_writer(&dir).unwrap();
        let v = b.version_ids().unwrap()[3];
        b.purge(
            b.generation(),
            &PurgeRequest {
                mode: PurgeMode::Pseudonymize,
                drop_elo: true,
                drop_timestamp: false,
                targets: vec![PurgeTarget::Side {
                    version: v,
                    color: Color::White,
                }],
                author: "op-1".into(),
            },
        )
        .unwrap();
        check(&b, false, "purged");
        // Built again over the purge: the rewritten version is counted one
        // by one, from its record.
        b.build_aggregates().unwrap();
        check(&b, true, "rebuilt after the purge");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// `n` distinct games, `tag` making the source unique.
    fn games(tag: &str, n: usize) -> Vec<u8> {
        let openings = [
            "1. e4 e5 2. Nf3",
            "1. d4 d5 2. c4",
            "1. c4 e5",
            "1. Nf3 d5 2. g3",
        ];
        let results = ["1-0", "0-1", "1/2-1/2"];
        let mut out = String::new();
        let rows = (0..n)
            .zip(2000_usize..)
            .zip(results.iter().cycle())
            .zip(openings.iter().cycle());
        for (((i, elo), r), moves) in rows {
            out.push_str(&format!(
                "[Event \"{tag}-{i}\"]\n[White \"W{i}\"]\n[Black \"B{i}\"]\n[Result \"{r}\"]\n[WhiteElo \"{elo}\"]\n\n{moves} {r}\n\n",
            ));
        }
        out.into_bytes()
    }

    /// After an import, the totals are rebuilt when missing or lagging by
    /// more than 1 % of the versions they count; otherwise the counts catch
    /// up one version at a time.
    #[test]
    fn totals_refreshed_after_imports() {
        let dir = std::env::temp_dir().join(format!("gpv-s4refresh-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        Base::create(&dir, [11; 16]).unwrap();
        let mut b = Base::open_writer(&dir).unwrap();
        let policy = StorePolicy::default();
        // Empty base: nothing to build.
        assert!(b.refresh_aggregates().unwrap().is_none());

        // Never built: built.
        b.import(&games("a", 150)[..], meta("a.pgn"), &policy)
            .unwrap();
        b.flush().unwrap();
        let first = b.refresh_aggregates().unwrap().expect("first build");
        assert_eq!(first.snapshot.versions, 150);
        check(&b, true, "first build");
        // Nothing new: kept.
        assert!(b.refresh_aggregates().unwrap().is_none());

        // One game (under 1 %): kept, caught up at each count.
        b.import(&games("b", 1)[..], meta("b.pgn"), &policy)
            .unwrap();
        b.flush().unwrap();
        assert!(b.refresh_aggregates().unwrap().is_none());
        check(&b, true, "one game since the build");
        let (count, ..) = answer(&b, "count games", false);
        assert_eq!(count, 151);

        // Five games (over 1 %): rebuilt, nothing left to catch up.
        b.import(&games("c", 5)[..], meta("c.pgn"), &policy)
            .unwrap();
        b.flush().unwrap();
        let again = b.refresh_aggregates().unwrap().expect("rebuilt");
        assert_eq!(again.snapshot.versions, 156);
        assert!(b.refresh_aggregates().unwrap().is_none());
        check(&b, true, "rebuilt after the import");

        // A purge leaves the totals unusable: rebuilt at the next refresh.
        let v = b.version_ids().unwrap()[3];
        b.purge(
            b.generation(),
            &PurgeRequest {
                mode: PurgeMode::Pseudonymize,
                drop_elo: true,
                drop_timestamp: false,
                targets: vec![PurgeTarget::Side {
                    version: v,
                    color: Color::White,
                }],
                author: "op-1".into(),
            },
        )
        .unwrap();
        check(&b, false, "purged");
        assert!(b.refresh_aggregates().unwrap().is_some());
        check(&b, true, "rebuilt after the purge");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// P04, AT21: a base rewritten in each codec reads the same.
#[cfg(test)]
mod s4_codecs {
    use gpv_core::catalog::SourceMeta;
    use gpv_core::store::segment::Codec;
    use gpv_core::store::{Base, StorePolicy};
    use gpv_core::vql::exec::{Options, run};
    use gpv_core::vql::parse;

    const QUERIES: &[&str] = &[
        "count games",
        "count games where white = \"Alpha, A\"",
        "count games where contains moves \"Nf3 Nc6\"",
        "count moves where position = fen \"rnbqkbnr/pppppppp/8/8/4P3/8/PPPP1PPP/RNBQKBNR b KQkq - 0 1\"",
        "count games where plies > 10 and result = \"1-0\"",
    ];

    fn answers(b: &Base) -> Vec<Option<u64>> {
        QUERIES
            .iter()
            .map(|q| {
                run(b, &parse(q).unwrap(), &Options::default())
                    .unwrap()
                    .count
            })
            .collect()
    }

    #[test]
    fn every_codec_reads_the_same() {
        let dir = std::env::temp_dir().join(format!("gpv-s4codec-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        Base::create(&dir, [12; 16]).unwrap();
        let mut b = Base::open_writer(&dir).unwrap();
        let pgn = include_bytes!("../../../tests/fixtures/contract.pgn");
        let meta = SourceMeta {
            origin: "contract.pgn".into(),
            ..SourceMeta::default()
        };
        b.import(&pgn[..], meta, &StorePolicy::default()).unwrap();
        b.flush().unwrap();
        let expected = answers(&b);
        drop(b);
        let mut sizes = Vec::new();
        for codec in [Codec::Plain, Codec::Delta, Codec::DeltaZstd] {
            let mut b = Base::open_writer(&dir).unwrap();
            b.set_codec(codec);
            b.compact(None).unwrap();
            drop(b);
            let b = Base::open(&dir).unwrap();
            assert_eq!(b.verify().unwrap(), Vec::<String>::new(), "{codec:?}");
            assert_eq!(answers(&b), expected, "{codec:?}");
            sizes.push(b.stats().unwrap().segment_bytes);
        }
        // Delta is no larger than Plain.
        assert!(sizes[1] <= sizes[0], "{sizes:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// Review 2026-12-10, CODE-C5: GP-V-IR says nothing the text cannot.
#[test]
fn ir_refuses_what_the_text_cannot_say() {
    use gpv_core::vql::from_ir;
    let q = gpv_core::vql::parse("games where reaches pattern { white N on d5 }").unwrap();
    let json = serde_json::to_string(&q).unwrap();
    assert_eq!(from_ir(&json).unwrap(), q);
    assert!(from_ir(&json.replace("[\"d5\"]", "[]")).is_err());
    let filter = serde_json::to_string(&q.filter).unwrap();
    for empty in ["{\"or\":[]}", "{\"not\":{\"and\":[]}}"] {
        assert!(from_ir(&json.replace(&filter, empty)).is_err(), "{empty}");
    }
}
