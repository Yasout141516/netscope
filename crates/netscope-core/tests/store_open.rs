use netscope_core::store::open_store;
use std::fs;

#[test]
fn corrupt_file_is_renamed_and_replaced() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sub").join("netscope.db");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, b"not a database").unwrap();

    let (w, report) = open_store(&path, 1_700_000_000_000).unwrap();
    let moved = report.recovered_from.expect("recovered");
    assert!(moved.to_str().unwrap().contains(".corrupt-20231114-221320"));
    assert_eq!(fs::read(&moved).unwrap(), b"not a database");
    assert_eq!(report.closed_open_incidents, 0);
    w.flush();
    // The fresh database is usable.
    let c = rusqlite::Connection::open(&path).unwrap();
    let n: i64 = c
        .query_row("SELECT COUNT(*) FROM samples", [], |r| r.get(0))
        .unwrap();
    assert_eq!(n, 0);
}

#[test]
fn missing_parent_directories_are_created() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a").join("b").join("netscope.db");
    let (_w, report) = open_store(&path, 0).unwrap();
    assert!(report.recovered_from.is_none());
    assert!(path.exists());
}
