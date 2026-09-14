//! Probe: does a truncate + recompute from `max_from` rewrite the middle of a
//! compressed EagerVec on disk, or only append at the old tail?
use rawdb::Database;
use tempfile::TempDir;
use vecdb::{AnyStoredVec, AnyVec, EagerVec, Exit, ImportOptions, ImportableVec, PcoVec, ReadableVec, Result, Version, WritableVec};

type V = EagerVec<PcoVec<usize, u32>>;

fn import(db: &Database, name: &str) -> Result<V> {
    let options: ImportOptions = (db, name, Version::ONE).into();
    V::forced_import_with(options)
}

#[test]
fn truncate_then_recompute_rewrites_middle() -> Result<()> {
    let temp = TempDir::new()?;
    let db = Database::open(temp.path())?;
    let exit = Exit::new();
    let mut src = import(&db, "src")?;
    let mut dst = import(&db, "dst")?;

    for i in 0..3000u32 { src.push(i); }
    src.write()?;
    dst.compute_transform(0usize, &src, |(i, v, _)| (i, v * 2), &exit)?;
    assert_eq!(dst.collect(), (0..3000u32).map(|v| v * 2).collect::<Vec<_>>());

    // Rewrite the source from 1500 with different values, 2 longer than before.
    src.truncate_if_needed_at(1500)?;
    for i in 1500..3002u32 { src.push(i + 100_000); }
    src.write()?;
    assert_eq!(src.len(), 3002);
    let src_expected: Vec<u32> = (0..1500u32).chain((1500..3002u32).map(|v| v + 100_000)).collect();
    assert_eq!(src.collect(), src_expected, "source after truncate+push+write");

    dst.compute_transform(1500usize, &src, |(i, v, _)| (i, v * 2), &exit)?;
    let expected: Vec<u32> = src_expected.iter().map(|v| v * 2).collect();
    assert_eq!(dst.len(), 3002);
    assert_eq!(dst.collect(), expected, "dst in-memory after recompute");

    drop(dst);
    drop(src);
    let dst2 = import(&db, "dst")?;
    assert_eq!(dst2.collect(), expected, "dst after reopen");
    Ok(())
}

/// Same as above, but the vecs (and the Database) are reopened from disk
/// between the initial compute and the truncating recompute, as happens in
/// production where the walk-back runs in a fresh process.
#[test]
fn truncate_then_recompute_after_reopen() -> Result<()> {
    let temp = TempDir::new()?;
    let exit = Exit::new();
    {
        let db = Database::open(temp.path())?;
        let mut src = import(&db, "src")?;
        let mut dst = import(&db, "dst")?;
        for i in 0..3000u32 { src.push(i); }
        src.write()?;
        dst.compute_transform(0usize, &src, |(i, v, _)| (i, v * 2), &exit)?;
        assert_eq!(dst.len(), 3000);
    }
    let src_expected: Vec<u32> = (0..1500u32).chain((1500..3002u32).map(|v| v + 100_000)).collect();
    let expected: Vec<u32> = src_expected.iter().map(|v| v * 2).collect();
    {
        let db = Database::open(temp.path())?;
        let mut src = import(&db, "src")?;
        let mut dst = import(&db, "dst")?;
        assert_eq!(dst.len(), 3000, "dst len after reopen");
        src.truncate_if_needed_at(1500)?;
        for i in 1500..3002u32 { src.push(i + 100_000); }
        src.write()?;
        assert_eq!(src.collect(), src_expected, "source after reopen+truncate+push+write");
        dst.compute_transform(1500usize, &src, |(i, v, _)| (i, v * 2), &exit)?;
        assert_eq!(dst.len(), 3002);
        assert_eq!(dst.collect(), expected, "dst in-memory after recompute (reopened)");
    }
    {
        let db = Database::open(temp.path())?;
        let dst = import(&db, "dst")?;
        assert_eq!(dst.collect(), expected, "dst after second reopen");
    }
    Ok(())
}
