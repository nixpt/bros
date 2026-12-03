//! Temp-name collisions (BROS-4 finding 2). Own test binary: the temp-name
//! counter is process-global, so this single test owns it and knows the
//! sequence numbers that will be tried (0, 1, 2, ...).

use std::fs;

use bros::{Bros, BrosPath, LocalBros};
use tempfile::TempDir;

fn decoy(dir: &std::path::Path, name: &str, seq: u64) -> std::path::PathBuf {
    dir.join(format!(".{name}.bros-{:?}-{seq}.tmp", std::process::id()))
}

#[tokio::test]
async fn collision_never_clobbers_foreign_temp_and_is_bounded() {
    let t = TempDir::new().unwrap();
    let dest = t.path().join("out.txt");
    let bros = LocalBros::new();
    let p = BrosPath::from(dest.clone());

    // Foreign files squatting on the first four candidate names.
    for seq in 0..4 {
        fs::write(decoy(t.path(), "out.txt", seq), "foreign").unwrap();
    }
    bros.write_atomic_text(&p, "mine").await.unwrap();
    assert_eq!(fs::read_to_string(&dest).unwrap(), "mine");
    for seq in 0..4 {
        assert_eq!(
            fs::read_to_string(decoy(t.path(), "out.txt", seq)).unwrap(),
            "foreign",
            "foreign temp {seq} was clobbered or removed"
        );
    }

    // Every name in a wide range taken: bounded retries, then an error,
    // and still nothing of ours or theirs is removed.
    for seq in 4..400 {
        fs::write(decoy(t.path(), "out.txt", seq), "foreign").unwrap();
    }
    let err = bros.write_atomic_text(&p, "again").await.unwrap_err();
    assert!(
        err.downcast_ref::<std::io::Error>()
            .is_some_and(|e| e.kind() == std::io::ErrorKind::AlreadyExists),
        "{err:?}"
    );
    assert_eq!(fs::read_to_string(&dest).unwrap(), "mine");
    for seq in 4..400 {
        assert_eq!(
            fs::read_to_string(decoy(t.path(), "out.txt", seq)).unwrap(),
            "foreign"
        );
    }
}
