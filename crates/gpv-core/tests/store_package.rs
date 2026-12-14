//! S2.6b: portable packages and signed deltas (PKG01, PKG02), recipe
//! AT48, on a controlled fixture.
//!
//! A publisher base goes through generations N−1, N and M (new games, a
//! curation operation and a purge between N and M). Package N opens in
//! place, read-only, with the same answers as the base. A consumer
//! unpacks package N, then applies the signed delta N → M: the result is
//! the base M built directly, file for file, and the purge travelled with
//! the delta. A corrupted delta, a delta for N−1, a delta signed by
//! another key, a delta applied twice and a base modified locally are all
//! refused without any write.

#[cfg(test)]
mod at48 {
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};

    use gpv_core::catalog::{SourceMeta, VersionId};
    use gpv_core::curation::Actor;
    use gpv_core::position::PositionKey;
    use gpv_core::store::package::{PackOptions, public_key};
    use gpv_core::store::purge::{PurgeMode, PurgeRequest, PurgeTarget};
    use gpv_core::store::{Base, StoreError, StorePolicy};
    use sha2::{Digest, Sha256};

    const A1: &[u8] = b"[Event \"A\"]\n[White \"Doe, Jane\"]\n[Black \"Roe, Rick\"]\n[Result \"1-0\"]\n\n1. e4 e5 2. Nf3 Nc6 1-0\n";
    const A2: &[u8] = b"[Event \"A\"]\n[White \"Roe, Rick\"]\n[Black \"Poe, Pat\"]\n[Result \"0-1\"]\n\n1. d4 d5 0-1\n";
    const B: &[u8] = b"[Event \"B\"]\n[White \"Poe, Pat\"]\n[Black \"Roe, Rick\"]\n[Result \"*\"]\n\n1. e4 e5 2. Nf3 Nf6 *\n\n\
    [Event \"B\"]\n[White \"Roe, Rick\"]\n[Black \"Poe, Pat\"]\n[Result \"*\"]\n\n1. c4 *\n";
    const LOCAL: &[u8] =
        b"[Event \"Local\"]\n[White \"X\"]\n[Black \"Y\"]\n[Result \"*\"]\n\n1. g3 *\n";
    const AFTER_E5: &str = "rnbqkbnr/pppp1ppp/8/4p3/4P3/8/PPPP1PPP/RNBQKBNR w KQkq - 0 2";
    const KEY: [u8; 32] = [11; 32];
    const OTHER: [u8; 32] = [12; 32];

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("gpv-pkg-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let _ = std::fs::remove_file(&d);
        d
    }

    fn import(b: &mut Base, bytes: &[u8], origin: &str) -> Result<(), StoreError> {
        b.import(
            bytes,
            SourceMeta {
                origin: origin.into(),
                rights: Some("CC0".into()),
                ..SourceMeta::default()
            },
            &StorePolicy::default(),
        )?;
        b.flush()
    }

    fn opts(key: Option<[u8; 32]>) -> PackOptions {
        PackOptions {
            sources: true,
            notice: Some("fixture, no rights reserved".into()),
            key,
        }
    }

    /// Every file of a base directory (but LOCK and tmp/): path → SHA-256.
    fn snapshot(root: &Path) -> BTreeMap<String, String> {
        let mut out = BTreeMap::new();
        let mut stack = vec![root.to_path_buf()];
        while let Some(d) = stack.pop() {
            for e in std::fs::read_dir(&d).unwrap() {
                let p = e.unwrap().path();
                let rel = p.strip_prefix(root).unwrap().to_string_lossy().into_owned();
                if rel == "LOCK" || rel.starts_with("tmp") {
                    continue;
                }
                if p.is_dir() {
                    stack.push(p);
                } else {
                    let h = Sha256::digest(std::fs::read(&p).unwrap());
                    out.insert(rel, format!("{h:x}"));
                }
            }
        }
        out
    }

    /// What the base answers.
    fn answers(b: &Base) -> Vec<String> {
        let mut out = vec![format!("g{} {:?}", b.generation(), b.purges().len())];
        let key = {
            let f = gpv_core::fen::import_classical(AFTER_E5).unwrap();
            PositionKey::new(&f.board, gpv_core::position::RuleFamily::Classical)
        };
        out.push(format!("{:?}", b.occurrences(&key).unwrap()));
        for v in 0..8 {
            if let Some(ver) = b.version(VersionId(v)).unwrap() {
                let bytes = b.version_bytes(&ver).unwrap();
                out.push(format!(
                    "v{v} g{} {:?} {}",
                    ver.game.0,
                    ver.tags,
                    String::from_utf8_lossy(&bytes)
                ));
            }
        }
        out.push(format!(
            "{:?}",
            b.curation_journal().unwrap().last().map(|e| e.hash.clone())
        ));
        out
    }

    fn refused(c: &mut Base, root: &Path, delta: &Path, key: &[u8; 32], what: &str) -> StoreError {
        let before = snapshot(root);
        let g = c.generation();
        let e = c.apply_delta(delta, key).expect_err(what);
        assert_eq!(c.generation(), g, "{what}: generation unchanged");
        assert_eq!(snapshot(root), before, "{what}: no write");
        e
    }

    #[test]
    fn package_and_delta() {
        let (publ, cons, local, direct) =
            (temp("pub"), temp("cons"), temp("local"), temp("direct"));
        let dir = temp("files");
        std::fs::create_dir_all(&dir).unwrap();
        let p = |n: &str| dir.join(n);

        // Publisher: N−1, N.
        Base::create(&publ, [3; 16]).unwrap();
        let mut b = Base::open_writer(&publ).unwrap();
        import(&mut b, A1, "a1.pgn").unwrap();
        b.package(&p("n-1.gpvp"), &opts(Some(KEY))).unwrap();
        import(&mut b, A2, "a2.pgn").unwrap();
        let n = b.generation();
        let r = b.package(&p("n.gpvp"), &opts(Some(KEY))).unwrap();
        assert!(r.signed);
        b.package(
            &p("n-nosrc.gpvp"),
            &PackOptions {
                sources: false,
                ..opts(None)
            },
        )
        .unwrap();
        let at_n = answers(&b);

        // PKG01: opened in place, read-only, same answers.
        let pk = Base::open(&p("n.gpvp")).unwrap();
        assert_eq!(answers(&pk), at_n);
        assert!(pk.verify().unwrap().is_empty());
        let h = pk.package_header().unwrap();
        assert_eq!((h.generation, h.sources_included), (n, true));
        assert_eq!(h.rights.len(), 2);
        assert!(h.rights.iter().all(|r| r.rights.as_deref() == Some("CC0")));
        assert!(Base::open_writer(&p("n.gpvp")).is_err(), "read-only");
        let ns = Base::open(&p("n-nosrc.gpvp")).unwrap();
        assert_eq!(ns.stats().unwrap().versions, 2);
        let v0 = ns.version(VersionId(0)).unwrap().unwrap();
        assert!(ns.version_bytes(&v0).is_err(), "sources excluded");
        // A damaged package is detected.
        let mut raw = std::fs::read(p("n.gpvp")).unwrap();
        let last = raw.len() - 1;
        raw[last] ^= 0x55;
        std::fs::write(p("n-bad.gpvp"), &raw).unwrap();
        assert!(Base::open(&p("n-bad.gpvp")).map_or(true, |b| !b.verify().unwrap().is_empty()));

        // Publisher: M = N + games + curation + a purge.
        import(&mut b, B, "b.pgn").unwrap();
        let actor = Actor {
            author: "op".into(),
            reason: "fixture".into(),
        };
        b.create_player(b.generation(), &actor).unwrap();
        let sides = b.sides_named("Doe, Jane").unwrap();
        let targets = sides
            .iter()
            .map(|(version, color)| PurgeTarget::Side {
                version: *version,
                color: *color,
            })
            .collect();
        let report = b
            .purge(
                b.generation(),
                &PurgeRequest {
                    mode: PurgeMode::Anonymize,
                    drop_elo: false,
                    drop_timestamp: false,
                    targets,
                    author: "op".into(),
                },
            )
            .unwrap();
        assert!(report.remaining.is_empty());
        let m = b.generation();
        let at_m = answers(&b);
        b.delta(&p("n.gpvp"), &p("n-m.gpvd"), &opts(Some(KEY)))
            .unwrap();
        b.delta(&p("n-1.gpvp"), &p("n-1-m.gpvd"), &opts(Some(KEY)))
            .unwrap();
        b.delta(&p("n.gpvp"), &p("n-m-other.gpvd"), &opts(Some(OTHER)))
            .unwrap();
        assert!(
            b.delta(&p("n.gpvp"), &p("unsigned.gpvd"), &opts(None))
                .is_err()
        );
        b.package(&p("m.gpvp"), &opts(Some(KEY))).unwrap();
        drop(b);
        Base::unpack(&p("m.gpvp"), &direct).unwrap();
        assert!(Base::open(&p("n-m.gpvd")).is_err(), "a delta is not a base");

        // Consumer at N.
        Base::unpack(&p("n.gpvp"), &cons).unwrap();
        let mut c = Base::open_writer(&cons).unwrap();
        assert_eq!(answers(&c), at_n);
        let pk = public_key(&KEY);

        // Corrupted delta: a byte of a file flipped.
        let mut raw = std::fs::read(p("n-m.gpvd")).unwrap();
        let last = raw.len() - 1;
        raw[last] ^= 0x01;
        std::fs::write(p("bad.gpvd"), &raw).unwrap();
        refused(&mut c, &cons, &p("bad.gpvd"), &pk, "corrupted delta");
        // Header altered after signing: the signature no longer verifies.
        // One byte of the header changes, the rest of the file is kept
        // as is (it is not text: a lossy round trip would also alter the
        // header length and fail before the signature).
        let mut raw = std::fs::read(p("n-m.gpvd")).unwrap();
        let needle = b"fixture, no rights reserved";
        let at = raw
            .windows(needle.len())
            .position(|w| w == needle)
            .expect("rights text in the header");
        raw[at + needle.len() - 1] = b'D';
        std::fs::write(p("forged.gpvd"), &raw).unwrap();
        let e = refused(&mut c, &cons, &p("forged.gpvd"), &pk, "forged header");
        assert!(e.to_string().contains("signature"), "{e}");
        // Delta for N−1.
        let e = refused(&mut c, &cons, &p("n-1-m.gpvd"), &pk, "delta for N-1");
        assert!(matches!(e, StoreError::Conflict(_)), "{e}");
        // Signed by another key; or the right delta with the wrong key.
        refused(&mut c, &cons, &p("n-m-other.gpvd"), &pk, "other signer");
        refused(
            &mut c,
            &cons,
            &p("n-m.gpvd"),
            &public_key(&OTHER),
            "wrong trusted key",
        );

        // Valid: N + delta = M built directly.
        let r = c.apply_delta(&p("n-m.gpvd"), &pk).unwrap();
        assert_eq!((r.from, r.to, r.purges_applied), (n, m, 1));
        assert!(r.files_collected > 0, "purged files collected");
        assert_eq!(answers(&c), at_m);
        assert_eq!(snapshot(&cons), snapshot(&direct), "same files, same bytes");
        assert!(c.verify().unwrap().is_empty());
        for (path, _) in snapshot(&cons) {
            let bytes = std::fs::read(cons.join(&path)).unwrap();
            assert!(!bytes.windows(8).any(|w| w == b"Doe, Jan"), "{path}");
        }
        // Applied twice: refused.
        let e = refused(&mut c, &cons, &p("n-m.gpvd"), &pk, "applied twice");
        assert!(matches!(e, StoreError::Conflict(_)));
        drop(c);
        let c = Base::open(&cons).unwrap();
        assert_eq!(answers(&c), at_m);
        drop(c);

        // A base modified locally is refused.
        Base::unpack(&p("n.gpvp"), &local).unwrap();
        let mut l = Base::open_writer(&local).unwrap();
        import(&mut l, LOCAL, "local.pgn").unwrap();
        let e = refused(&mut l, &local, &p("n-m.gpvd"), &pk, "modified locally");
        assert!(matches!(e, StoreError::Conflict(_)));
        drop(l);

        for d in [&publ, &cons, &local, &direct, &dir] {
            let _ = std::fs::remove_dir_all(d);
        }
    }

    /// The package `src` with its header changed by `edit`.
    fn forged(src: &Path, dest: &Path, edit: impl FnOnce(&mut serde_json::Value)) {
        let raw = std::fs::read(src).unwrap();
        let len = usize::try_from(u64::from_le_bytes(raw[8..16].try_into().unwrap())).unwrap();
        let mut header: serde_json::Value =
            serde_json::from_slice(&raw[16..len.saturating_add(16)]).unwrap();
        edit(&mut header);
        let json = serde_json::to_vec(&header).unwrap();
        let mut out = raw[..8].to_vec();
        out.extend_from_slice(&(json.len() as u64).to_le_bytes());
        out.extend_from_slice(&json);
        out.extend_from_slice(&raw[len.saturating_add(16)..]);
        std::fs::write(dest, out).unwrap();
    }

    /// Review 2026-12-10 (ROB-R2, ROB-R3): an unsigned package is
    /// untrusted input. A path outside `segments/`, `sources/` and
    /// `manifests/` is refused before anything is written, and packing or
    /// unpacking never touches a file or directory beside the destination.
    #[test]
    fn hostile_package_paths_are_refused_and_neighbours_kept() {
        let work = temp("hostile");
        std::fs::create_dir_all(&work).unwrap();
        let root = work.join("base");
        Base::create(&root, [5; 16]).unwrap();
        let mut b = Base::open_writer(&root).unwrap();
        import(&mut b, A1, "a1.pgn").unwrap();

        // Neighbours named like the old staging files survive.
        std::fs::write(work.join("good.partial"), b"keep me").unwrap();
        b.package(&work.join("good.gpvp"), &opts(None)).unwrap();
        assert_eq!(
            std::fs::read(work.join("good.partial")).unwrap(),
            b"keep me"
        );
        std::fs::create_dir(work.join("out.partial")).unwrap();
        std::fs::write(work.join("out.partial").join("f"), b"keep me").unwrap();
        Base::unpack(&work.join("good.gpvp"), &work.join("out")).unwrap();
        assert_eq!(
            std::fs::read(work.join("out.partial").join("f")).unwrap(),
            b"keep me"
        );
        assert!(Base::open(&work.join("out")).is_ok());

        let evil = work.join("evil");
        let absolute = evil.to_string_lossy().into_owned();
        let bad_files = [
            absolute.as_str(),
            "segments/../../evil",
            "segments/a/b",
            "sources/not-a-sha",
            "manifests/../CURRENT",
            "CURRENT",
        ];
        for (i, path) in bad_files.iter().enumerate() {
            let pkg = work.join(format!("bad{i}.gpvp"));
            forged(&work.join("good.gpvp"), &pkg, |h| {
                h["files"][0]["path"] = serde_json::Value::from(*path);
            });
            let dest = work.join(format!("dest{i}"));
            assert!(Base::open(&pkg).is_err(), "{path}: opened");
            assert!(Base::unpack(&pkg, &dest).is_err(), "{path}: unpacked");
            assert!(!evil.exists(), "{path}: wrote outside the destination");
            assert!(!dest.exists(), "{path}: destination created");
        }
        let pkg = work.join("badmanifest.gpvp");
        forged(&work.join("good.gpvp"), &pkg, |h| {
            h["manifest"] = serde_json::Value::from(absolute.clone());
        });
        assert!(Base::unpack(&pkg, &work.join("destm")).is_err());
        assert!(!evil.exists());
        // No staging directory is left behind by the refusals.
        let left: Vec<_> = std::fs::read_dir(&work)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with('.'))
            .collect();
        assert!(left.is_empty(), "staging left: {left:?}");
        drop(b);
        let _ = std::fs::remove_dir_all(&work);
    }
}
