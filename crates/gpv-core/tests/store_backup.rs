//! S2.4: backup and verified restoration (T06, FIN11). A restoration is a
//! real one: a new directory, every file checked, the base verified and
//! its answers compared before activation.

use std::path::{Path, PathBuf};

use gpv_core::catalog::{ImportPolicy, SourceMeta};
use gpv_core::store::backup::INVENTORY;
use gpv_core::store::{Base, StoreError, StorePolicy};

const EDGE: &[u8] = include_bytes!("../../../tests/fixtures/scid/edge.pgn");
const FIXTURE: &[u8] = include_bytes!("../../../tests/oracle/gtp-0.2.0/fixture.pgn");
const MORE: &[u8] = b"[Event \"M\"]\n[Result \"*\"]\n\n1. c4 e5 2. Nc3 Nf6 *\n";

fn temp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("gpv-backup-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap_or_default();
    d
}

fn meta(origin: &str) -> SourceMeta {
    SourceMeta {
        origin: origin.into(),
        ..SourceMeta::default()
    }
}

fn policy(batch_bytes: usize) -> StorePolicy {
    StorePolicy {
        import: ImportPolicy {
            strict: false,
            ..ImportPolicy::default()
        },
        batch_bytes,
    }
}

fn base(root: &Path) -> Result<Base, StoreError> {
    Base::create(root, [4; 16])?;
    let mut b = Base::open_writer(root)?;
    b.import(EDGE, meta("edge.pgn"), &policy(1))?;
    b.import(FIXTURE, meta("fixture.pgn"), &policy(1 << 20))?;
    b.flush()?;
    Ok(b)
}

#[test]
fn a_backup_restores_into_a_new_directory_with_the_same_answers() {
    let work = temp("ok");
    let root = work.join("base");
    let writer = base(&root).unwrap();
    let expected = writer.result_check().unwrap();
    assert!(expected.positions > 10 && expected.versions > 5);

    // Never inside the base, never over an existing directory.
    assert!(writer.backup(&root.join("b")).is_err());
    assert!(writer.backup(&work).is_err());

    let backup = work.join("backup");
    let inventory = writer.backup(&backup).unwrap();
    assert_eq!(inventory.generation, writer.generation());
    assert_eq!(inventory.results, expected);
    assert!(
        inventory
            .files
            .iter()
            .any(|f| f.path.starts_with("sources/"))
    );
    let (_, problems) = Base::verify_backup(&backup).unwrap();
    assert!(problems.is_empty(), "{problems:?}");

    let restored = Base::restore(&backup, &work.join("restored")).unwrap();
    assert_eq!(restored.results, expected);
    let reopened = Base::open(&work.join("restored")).unwrap();
    assert_eq!(reopened.result_check().unwrap(), expected);
    assert_eq!(reopened.journal(), writer.journal());
    assert_eq!(reopened.database(), writer.database());
    assert!(reopened.verify().unwrap().is_empty());
    drop(reopened);
    // The restored base is a base: it accepts imports.
    let mut w = Base::open_writer(&work.join("restored")).unwrap();
    w.import(MORE, meta("more.pgn"), &policy(1 << 20)).unwrap();
    w.flush().unwrap();
    assert_eq!(w.stats().unwrap().versions, expected.stats.versions + 1);
    // Restoring over an existing directory is refused.
    assert!(Base::restore(&backup, &work.join("restored")).is_err());
    let _ = std::fs::remove_dir_all(&work);
}

#[test]
fn a_backup_is_a_consistent_snapshot_while_the_writer_publishes_and_collects() {
    let work = temp("snapshot");
    let root = work.join("base");
    let mut writer = base(&root).unwrap();
    let reader = Base::open(&root).unwrap();
    let at_n = reader.result_check().unwrap();
    // The writer moves on: new generation, compaction, collection of
    // everything the reader's generation used.
    writer
        .import(MORE, meta("more.pgn"), &policy(1 << 20))
        .unwrap();
    writer.flush().unwrap();
    writer.compact(None).unwrap();
    let collected = writer.collect(1, true).unwrap();
    assert!(collected.files.iter().any(|f| f.starts_with("segments/")));
    // The reader's backup is still generation N, complete and exact:
    // segments are copied through handles opened with the snapshot, the
    // manifest is the one it read, sources are still referenced.
    let inv = reader.backup(&work.join("backup")).unwrap();
    assert_eq!(inv.generation, reader.generation());
    assert_eq!(inv.results, at_n);
    let restored = Base::restore(&work.join("backup"), &work.join("restored")).unwrap();
    assert_eq!(restored.results, at_n);
    // Meanwhile the writer's base is generation N+2 with the extra game.
    assert_eq!(
        writer.result_check().unwrap().stats.versions,
        at_n.stats.versions + 1
    );
    let _ = std::fs::remove_dir_all(&work);
}

#[test]
fn damaged_or_incomplete_backups_are_not_restored() {
    let work = temp("bad");
    let root = work.join("base");
    let writer = base(&root).unwrap();
    let backup = work.join("backup");
    writer.backup(&backup).unwrap();
    let inventory: serde_json::Value =
        serde_json::from_slice(&std::fs::read(backup.join(INVENTORY)).unwrap()).unwrap();
    let segment = inventory["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["path"].as_str().unwrap().to_string())
        .find(|p| p.starts_with("segments/"))
        .unwrap();
    let source = inventory["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["path"].as_str().unwrap().to_string())
        .find(|p| p.starts_with("sources/"))
        .unwrap();

    let restore_fails = |what: &str| {
        let dest = work.join(format!("restored-{what}"));
        assert!(Base::restore(&backup, &dest).is_err(), "{what}");
        assert!(!dest.exists(), "{what}: not activated");
        let leftovers: Vec<_> = std::fs::read_dir(&work)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.file_name().to_string_lossy().contains("partial"))
            .collect();
        assert!(leftovers.is_empty(), "{what}: staging removed");
    };
    let flip = |path: &Path| {
        let mut b = std::fs::read(path).unwrap();
        let at = b.len() / 2;
        b[at] ^= 0xFF;
        std::fs::write(path, b).unwrap();
    };

    // A flipped byte in a segment, then in a source.
    for file in [&segment, &source] {
        let path = backup.join(file);
        let good = std::fs::read(&path).unwrap();
        flip(&path);
        let (_, problems) = Base::verify_backup(&backup).unwrap();
        assert_eq!(problems.len(), 1, "{problems:?}");
        restore_fails(file.split('/').next().unwrap());
        std::fs::write(&path, good).unwrap();
    }
    // A missing file; an extra file is reported by verify_backup.
    let path = backup.join(&source);
    let good = std::fs::read(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    restore_fails("missing");
    std::fs::write(&path, &good).unwrap();
    std::fs::write(backup.join("segments").join("extra.gseg"), b"x").unwrap();
    assert_eq!(Base::verify_backup(&backup).unwrap().1.len(), 1);
    std::fs::remove_file(backup.join("segments").join("extra.gseg")).unwrap();
    // An inventory whose expected answers differ: the restored base is
    // verified but not activated.
    let inv_path = backup.join(INVENTORY);
    let good_inv = std::fs::read(&inv_path).unwrap();
    let mut changed: serde_json::Value = serde_json::from_slice(&good_inv).unwrap();
    changed["results"]["digest"] = serde_json::json!("00".repeat(32));
    std::fs::write(&inv_path, serde_json::to_vec(&changed).unwrap()).unwrap();
    restore_fails("answers");
    // An inventory pointing outside the backup.
    changed = serde_json::from_slice(&good_inv).unwrap();
    changed["files"][0]["path"] = serde_json::json!("../../etc/passwd");
    std::fs::write(&inv_path, serde_json::to_vec(&changed).unwrap()).unwrap();
    restore_fails("path");
    // No inventory: an incomplete backup.
    std::fs::remove_file(&inv_path).unwrap();
    restore_fails("inventory");
    std::fs::write(&inv_path, &good_inv).unwrap();
    // Everything back in place: restores.
    Base::restore(&backup, &work.join("restored")).unwrap();
    let _ = std::fs::remove_dir_all(&work);
}

/// Review 2026-12-10, DATA-6: what an interrupted backup left is never
/// mixed with a new backup of the same name.
#[test]
fn an_interrupted_backup_is_not_reused() {
    let work = temp("interrupted");
    let b = base(&work.join("base")).unwrap();
    let stage = work.join(format!(".backup.partial-{}", std::process::id()));
    std::fs::create_dir_all(stage.join("segments")).unwrap();
    std::fs::write(stage.join("segments/stale.gseg"), b"x").unwrap();
    let e = b.backup(&work.join("backup")).unwrap_err();
    assert!(matches!(e, StoreError::Invalid(_)), "{e}");
    assert!(stage.join("segments/stale.gseg").exists() && !work.join("backup").exists());
    std::fs::remove_dir_all(&stage).unwrap();
    b.backup(&work.join("backup")).unwrap();
    std::fs::remove_dir_all(&work).unwrap();
}
