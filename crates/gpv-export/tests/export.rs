//! K29: Parquet and Arrow export of games and moves, read back.

#[cfg(test)]
mod k29 {
    use std::path::PathBuf;

    use arrow_array::cast::AsArray;
    use arrow_array::types::{Date32Type, UInt16Type, UInt32Type, UInt64Type};
    use arrow_array::{Array, RecordBatch};
    use gpv_core::catalog::{ImportPolicy, SourceMeta};
    use gpv_core::store::{Base, StorePolicy};
    use gpv_export::{Kind, NOTICE, Table, arrow_stream, parquet_bytes, write_parquet};
    use parquet::arrow::arrow_reader::ParquetRecordBatchReaderBuilder;

    /// g0 castles both ways and promotes; g1 a partial date and ratings;
    /// g2 from a set-up position.
    const PGN: &[u8] = b"[Event \"g0\"]\n[White \"A\"]\n[Black \"B\"]\n[Date \"2020.05.17\"]\n[Result \"1-0\"]\n\n\
1. e4 d5 2. exd5 Nf6 3. Nf3 Bg4 4. Be2 Qd6 5. O-O Nc6 6. dxc6 O-O-O 7. cxb7+ Kd7 8. b8=Q 1-0\n\n\
[Event \"g1\"]\n[White \"C\"]\n[Black \"D\"]\n[Date \"1858.10.??\"]\n[Result \"1/2-1/2\"]\n[WhiteElo \"2500\"]\n[BlackElo \"2400\"]\n[ECO \"C20\"]\n\n\
1. e4 e5 1/2-1/2\n\n\
[Event \"g2\"]\n[White \"E\"]\n[Black \"F\"]\n[Result \"0-1\"]\n[SetUp \"1\"]\n[FEN \"4k3/8/8/8/8/8/4P3/4K3 w - - 0 1\"]\n\n\
1. e4 Kd7 0-1\n";

    fn base(name: &str) -> (PathBuf, Base) {
        let root = std::env::temp_dir().join(format!("gpv-export-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        Base::create(&root, [7; 16]).unwrap();
        let mut b = Base::open_writer(&root).unwrap();
        b.import(
            PGN,
            SourceMeta {
                origin: "export.pgn".into(),
                ..SourceMeta::default()
            },
            &StorePolicy {
                import: ImportPolicy::default(),
                ..StorePolicy::default()
            },
        )
        .unwrap();
        b.flush().unwrap();
        (root, b)
    }

    fn read(bytes: Vec<u8>) -> (Vec<RecordBatch>, std::collections::HashMap<String, String>) {
        let builder = ParquetRecordBatchReaderBuilder::try_new(bytes::Bytes::from(bytes)).unwrap();
        let kv = builder
            .metadata()
            .file_metadata()
            .key_value_metadata()
            .unwrap()
            .iter()
            .map(|k| (k.key.clone(), k.value.clone().unwrap_or_default()))
            .collect();
        let batches = builder.build().unwrap().map(Result::unwrap).collect();
        (batches, kv)
    }

    fn strings(b: &RecordBatch, col: &str) -> Vec<Option<String>> {
        b.column_by_name(col)
            .unwrap()
            .as_string::<i32>()
            .iter()
            .map(|s| s.map(str::to_string))
            .collect()
    }

    #[test]
    fn moves_carry_san_and_uci_castling_and_promotion_included() {
        let (root, b) = base("moves");
        let (bytes, report) = parquet_bytes(&b, "games", Table::Moves, None, None).unwrap();
        assert_eq!((report.games, report.moves), (3, 15 + 2 + 2));
        let (batches, kv) = read(bytes);
        assert_eq!(kv.get("gpv.notice").map(String::as_str), Some(NOTICE));
        assert_eq!(kv.get("gpv.table").map(String::as_str), Some("moves"));
        assert_eq!(kv.get("gpv.query").map(String::as_str), Some("games"));
        let m = &batches[0];
        let san = strings(m, "san");
        let uci = strings(m, "uci");
        let pair = |s: &str| {
            let i = san.iter().position(|x| x.as_deref() == Some(s)).unwrap();
            uci[i].clone().unwrap()
        };
        assert_eq!(pair("O-O"), "e1g1");
        assert_eq!(pair("O-O-O"), "e8c8");
        assert_eq!(pair("b8=Q"), "b7b8q");
        assert_eq!(pair("Kd7"), "c8d7");
        let ply = m
            .column_by_name("ply")
            .unwrap()
            .as_primitive::<UInt16Type>();
        assert_eq!(ply.value(0), 1);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn games_carry_tags_typed_dates_and_ratings() {
        let (root, b) = base("games");
        let dest = root.join("games.parquet");
        let report = write_parquet(&b, "games", Table::Games, &dest).unwrap();
        assert_eq!(report.games, 3);
        let (batches, _) = read(std::fs::read(&dest).unwrap());
        let g = &batches[0];
        assert_eq!(g.num_rows(), 3);
        let event = strings(g, "event");
        let i1 = event
            .iter()
            .position(|e| e.as_deref() == Some("g1"))
            .unwrap();
        let i2 = event
            .iter()
            .position(|e| e.as_deref() == Some("g2"))
            .unwrap();
        let first = g
            .column_by_name("date_first")
            .unwrap()
            .as_primitive::<Date32Type>();
        let last = g
            .column_by_name("date_last")
            .unwrap()
            .as_primitive::<Date32Type>();
        // 1858-10-01 and 1858-10-31, in days since 1970-01-01.
        assert_eq!((first.value(i1), last.value(i1)), (-40_634, -40_604));
        assert!(first.is_null(i2));
        let elo = g
            .column_by_name("white_elo")
            .unwrap()
            .as_primitive::<UInt16Type>();
        assert_eq!(elo.value(i1), 2500);
        assert_eq!(strings(g, "eco")[i1].as_deref(), Some("C20"));
        let plies = g
            .column_by_name("plies")
            .unwrap()
            .as_primitive::<UInt32Type>();
        assert_eq!(plies.value(i1), 2);
        let fen = strings(g, "initial_fen");
        assert_eq!(fen[i1], None);
        assert_eq!(fen[i2].as_deref(), Some("4k3/8/8/8/8/8/4P3/4K3 w - - 0 1"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn the_query_selects_the_games_and_counts_are_refused() {
        let (root, b) = base("query");
        let (bytes, report) =
            arrow_stream(&b, "games where result = \"1-0\"", Table::Games, None, None).unwrap();
        assert_eq!(report.games, 1);
        let reader =
            arrow_ipc::reader::StreamReader::try_new(std::io::Cursor::new(bytes), None).unwrap();
        assert_eq!(
            reader
                .schema()
                .metadata()
                .get("gpv.notice")
                .map(String::as_str),
            Some(NOTICE)
        );
        let rows: Vec<RecordBatch> = reader.map(Result::unwrap).collect();
        assert_eq!(strings(&rows[0], "event"), vec![Some("g0".to_string())]);
        let version = rows[0]
            .column_by_name("version")
            .unwrap()
            .as_primitive::<UInt64Type>();
        assert_eq!(version.len(), 1);
        assert!(arrow_stream(&b, "count games", Table::Games, None, None).is_err());
        assert!(Table::parse("positions").is_err());
        let _ = std::fs::remove_dir_all(root);
    }

    /// Review 2026-12-10, SEC-S2: an in-memory export stops at its byte
    /// limit, with its own kind of error, and returns nothing; under the
    /// limit, the bytes are those of an export without limit.
    #[test]
    fn an_in_memory_export_stops_at_its_limit() {
        let (root, b) = base("limit");
        let (full, _) = parquet_bytes(&b, "games", Table::Moves, None, None).unwrap();
        // The limit counts the row group being built too (memory held,
        // not only the file): a roomy limit, then a tight one.
        let (same, _) = parquet_bytes(&b, "games", Table::Moves, None, Some(1 << 20)).unwrap();
        assert_eq!(same, full);
        let e = parquet_bytes(&b, "games", Table::Moves, None, Some(64)).unwrap_err();
        assert_eq!(e.1, Kind::TooLarge, "{e}");
        let (stream, _) = arrow_stream(&b, "games", Table::Games, None, None).unwrap();
        let (same, _) = arrow_stream(&b, "games", Table::Games, None, Some(stream.len())).unwrap();
        assert_eq!(same, stream);
        let e = arrow_stream(&b, "games", Table::Games, None, Some(64)).unwrap_err();
        assert_eq!(e.1, Kind::TooLarge, "{e}");
        let _ = std::fs::remove_dir_all(root);
    }
}
