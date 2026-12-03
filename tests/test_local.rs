use std::fs::{self, File};

use tempfile::TempDir;

use bros::{Bros, BrosError, BrosPath, LocalBros, StrOrBrosPath};

/// Build a BrosPath from a &Path without ambiguity.
///
/// `BrosPath::from` is shadowed by an inherent `from(PathBuf)` method, so
/// call the `From` trait method explicitly.
fn bp(p: &std::path::Path) -> BrosPath {
    <BrosPath as std::convert::From<&std::path::Path>>::from(p)
}

#[tokio::test]
async fn test_read_bytes_safe_default_limit_exceeded() {
    let temp_dir = TempDir::new().unwrap();
    let test_file = temp_dir.path().join("test.txt");

    // Sparse 150MB file: logical size exceeds the 100MB default limit without
    // actually allocating disk space.
    let f = File::create(&test_file).unwrap();
    f.set_len(150 * 1024 * 1024).unwrap();

    let bros = LocalBros::new();
    let result = bros.read_bytes_safe(&bp(&test_file), None).await;

    assert!(result.is_err());
    let err = result.err().unwrap();
    match err.downcast_ref::<BrosError>() {
        Some(BrosError::FileTooLarge { limit, .. }) => {
            assert_eq!(*limit, 100 * 1024 * 1024);
        }
        other => panic!("expected FileTooLarge, got: {other:?}"),
    }
    assert!(err.to_string().contains("exceeds limit of"));
}

#[tokio::test]
async fn test_read_bytes_safe_explicit_limit_exceeded() {
    let temp_dir = TempDir::new().unwrap();
    let test_file = temp_dir.path().join("test.txt");
    fs::write(&test_file, vec![0u8; 1024]).unwrap();

    let bros = LocalBros::new();
    let result = bros.read_bytes_safe(&bp(&test_file), Some(10)).await;

    assert!(result.is_err());
    let err = result.err().unwrap();
    match err.downcast_ref::<BrosError>() {
        Some(BrosError::FileTooLarge { size, limit, .. }) => {
            assert_eq!(*size, 1024);
            assert_eq!(*limit, 10);
        }
        other => panic!("expected FileTooLarge, got: {other:?}"),
    }
}

#[tokio::test]
async fn test_read_bytes_safe_within_limit() {
    let temp_dir = TempDir::new().unwrap();
    let test_file = temp_dir.path().join("test.txt");
    fs::write(&test_file, vec![1u8; 4096]).unwrap();

    let bros = LocalBros::new();
    let data = bros.read_bytes_safe(&bp(&test_file), None).await.unwrap();
    assert_eq!(data.len(), 4096);
}

#[tokio::test]
async fn test_read_bytes_safe_at_exact_limit() {
    let temp_dir = TempDir::new().unwrap();
    let test_file = temp_dir.path().join("test.txt");
    fs::write(&test_file, vec![1u8; 4096]).unwrap();

    // The limit is a cap: a file at exactly the limit passes, over it fails.
    let bros = LocalBros::new();
    let data = bros
        .read_bytes_safe(&bp(&test_file), Some(4096))
        .await
        .unwrap();
    assert_eq!(data.len(), 4096);
}

#[tokio::test]
async fn test_write_atomic_text() {
    let temp_dir = TempDir::new().unwrap();
    let test_file = temp_dir.path().join("test.txt");

    let bros = LocalBros::new();
    let content = "atomic test content";

    bros.write_atomic_text(&bp(&test_file), content)
        .await
        .unwrap();

    let read_content = fs::read_to_string(&test_file).unwrap();
    assert_eq!(read_content, content);
}

#[tokio::test]
async fn test_write_atomic_bytes() {
    let temp_dir = TempDir::new().unwrap();
    let test_file = temp_dir.path().join("test.txt");

    let bros = LocalBros::new();
    let content = b"atomic bytes content";

    bros.write_atomic_bytes(&bp(&test_file), content)
        .await
        .unwrap();

    let read_content = fs::read(&test_file).unwrap();
    assert_eq!(read_content, content);
}

#[tokio::test]
async fn test_write_atomic_concurrent_same_file() {
    let temp_dir = TempDir::new().unwrap();
    let test_file = temp_dir.path().join("shared.txt");

    // Concurrent atomic writes to the same file must not race on a shared
    // temp name — the winner is exactly one of the payloads, intact.
    let mut handles = Vec::new();
    for i in 0..8 {
        let path = bp(&test_file);
        let content = format!("payload-{i}");
        handles.push(tokio::spawn(async move {
            let bros = LocalBros::new();
            bros.write_atomic_text(&path, &content).await.unwrap()
        }));
    }
    for h in handles {
        h.await.unwrap();
    }

    let winner = fs::read_to_string(&test_file).unwrap();
    let valid = (0..8).any(|i| winner == format!("payload-{i}"));
    assert!(valid, "unexpected content: {winner:?}");

    // No leftover temp files.
    let entries = fs::read_dir(temp_dir.path()).unwrap().count();
    assert_eq!(entries, 1);
}

#[tokio::test]
async fn test_write_atomic_failure_cleans_up() {
    let temp_dir = TempDir::new().unwrap();
    let missing = temp_dir.path().join("no-such-dir");
    let test_file = missing.join("test.txt");
    let bros = LocalBros::new();

    let result = bros.write_atomic_text(&bp(&test_file), "never lands").await;
    assert!(result.is_err());

    // No litter anywhere (the parent dir doesn't even exist).
    assert!(!missing.exists());
}

#[tokio::test]
async fn test_write_atomic_overwrites_existing() {
    let temp_dir = TempDir::new().unwrap();
    let test_file = temp_dir.path().join("test.txt");
    fs::write(&test_file, "old content").unwrap();

    let bros = LocalBros::new();
    bros.write_atomic_text(&bp(&test_file), "new content")
        .await
        .unwrap();

    assert_eq!(fs::read_to_string(&test_file).unwrap(), "new content");
}

#[tokio::test]
async fn test_batch_write() {
    let temp_dir = TempDir::new().unwrap();
    let bros = LocalBros::new();

    let p1 = BrosPath::from(temp_dir.path().join("file1.txt"));
    let p2 = BrosPath::from(temp_dir.path().join("file2.txt"));
    let p3 = BrosPath::from(temp_dir.path().join("file3.txt"));
    let files = vec![(&p1, "content1"), (&p2, "content2"), (&p3, "content3")];

    let results = bros.batch_write(&files).await.unwrap();

    for result in &results {
        assert!(result.is_ok());
    }

    assert_eq!(
        fs::read_to_string(temp_dir.path().join("file1.txt")).unwrap(),
        "content1"
    );
    assert_eq!(
        fs::read_to_string(temp_dir.path().join("file2.txt")).unwrap(),
        "content2"
    );
    assert_eq!(
        fs::read_to_string(temp_dir.path().join("file3.txt")).unwrap(),
        "content3"
    );
}

#[tokio::test]
async fn test_batch_read_text() {
    let temp_dir = TempDir::new().unwrap();
    let bros = LocalBros::new();

    // Create test files
    fs::write(temp_dir.path().join("file1.txt"), "content1").unwrap();
    fs::write(temp_dir.path().join("file2.txt"), "content2").unwrap();
    fs::write(temp_dir.path().join("file3.txt"), "content3").unwrap();

    let p1 = BrosPath::from(temp_dir.path().join("file1.txt"));
    let p2 = BrosPath::from(temp_dir.path().join("file2.txt"));
    let p3 = BrosPath::from(temp_dir.path().join("file3.txt"));
    let paths = vec![&p1, &p2, &p3];

    let results = bros.batch_read_text(&paths).await.unwrap();

    assert_eq!(results[0].as_ref().unwrap(), "content1");
    assert_eq!(results[1].as_ref().unwrap(), "content2");
    assert_eq!(results[2].as_ref().unwrap(), "content3");
}

#[tokio::test]
async fn test_normalize_path_cross_platform() {
    let bros = LocalBros::new();

    // Test relative paths
    let path1 = bros.normpath(&StrOrBrosPath::Str("./a/b/../c"));
    assert_eq!(path1.as_path().to_string_lossy(), "a/c");

    // Test absolute paths
    let path2 = bros.normpath(&StrOrBrosPath::Str("/a/b/../c"));
    assert_eq!(path2.as_path().to_string_lossy(), "/a/c");

    // Test multiple ..
    let path3 = bros.normpath(&StrOrBrosPath::Str("a/b/c/../../d"));
    assert_eq!(path3.as_path().to_string_lossy(), "a/d");
}

#[tokio::test]
async fn test_mkdir_parents() {
    let temp_dir = TempDir::new().unwrap();
    let bros = LocalBros::new();

    let path = temp_dir.path().join("a/b/c");
    bros.mkdir(&bp(&path), true, false).await.unwrap();

    assert!(path.exists());
}

#[tokio::test]
async fn test_mkdir_exist_ok() {
    let temp_dir = TempDir::new().unwrap();
    let bros = LocalBros::new();

    let path = temp_dir.path().join("a");
    fs::create_dir(&path).unwrap();

    // Should not fail even though directory exists
    bros.mkdir(&bp(&path), false, true).await.unwrap();
}

#[tokio::test]
async fn test_mkdir_not_exist_ok() {
    let temp_dir = TempDir::new().unwrap();
    let bros = LocalBros::new();

    let path = temp_dir.path().join("a");
    fs::create_dir(&path).unwrap();

    let result = bros.mkdir(&bp(&path), false, false).await;
    assert!(result.is_err());
}

#[tokio::test]
async fn test_mkdir_exist_ok_does_not_swallow_missing_parent() {
    let temp_dir = TempDir::new().unwrap();
    let bros = LocalBros::new();

    // A missing parent is a real failure, not an "already exists" condition.
    // `exist_ok` must not mask it.
    let path = temp_dir.path().join("no-such-parent/child");
    let result = bros.mkdir(&bp(&path), false, true).await;
    assert!(
        result.is_err(),
        "exist_ok=true masked a missing-parent failure"
    );
}

#[tokio::test]
async fn test_read_lines_to_string_preserves_newlines() {
    let temp_dir = TempDir::new().unwrap();

    // Trailing newline is part of the file and must be preserved exactly —
    // no doubled newlines from joining lines that already carry their `\n`.
    //
    // `read_lines_to_string` is a `BrosPath` inherent method that resolves the
    // current bros from the task-local/global fallback (a `LocalBros` here).
    let file = temp_dir.path().join("a.txt");
    fs::write(&file, "a\nb\n").unwrap();
    let out = bp(&file).read_lines_to_string().await.unwrap();
    assert_eq!(out, "a\nb\n");

    // No trailing newline is also preserved exactly.
    let file2 = temp_dir.path().join("b.txt");
    fs::write(&file2, "a\nb").unwrap();
    let out2 = bp(&file2).read_lines_to_string().await.unwrap();
    assert_eq!(out2, "a\nb");

    // Blank lines survive.
    let file3 = temp_dir.path().join("c.txt");
    fs::write(&file3, "a\n\nb\n").unwrap();
    let out3 = bp(&file3).read_lines_to_string().await.unwrap();
    assert_eq!(out3, "a\n\nb\n");
}

#[cfg(unix)]
#[tokio::test]
async fn test_killed_process_reports_nonzero_exit() {
    let bros = LocalBros::new();

    let mut process = bros
        .exec(&["sleep".to_string(), "30".to_string()])
        .await
        .unwrap();
    process.kill().await.unwrap();
    let code = process.wait().await.unwrap();

    // The key regression guard: a signal kill must never read as 0. The exact
    // signal is a backend detail (tokio's `kill()` is SIGKILL = 137 on Unix,
    // but a SIGTERM-based backend yields 143), so we assert it is a genuine
    // signal-derived code: 128 + signal, i.e. in the 128..=255 range.
    assert!(
        code > 0,
        "signal-killed process reported non-positive exit {code}"
    );
    assert!(
        (128..=255).contains(&code),
        "expected a signal-derived exit code, got {code}"
    );
}

#[tokio::test]
async fn test_exec() {
    let bros = LocalBros::new();

    let args = vec!["echo".to_string(), "test".to_string()];
    let mut process = bros.exec(&args).await.unwrap();

    let stdout = process.stdout();
    let output = stdout.readline().await.unwrap();
    let output_str = String::from_utf8_lossy(&output);

    assert!(output_str.contains("test"));
}

#[tokio::test]
async fn test_iterdir() {
    let temp_dir = TempDir::new().unwrap();
    let bros = LocalBros::new();

    // Create some test files
    fs::write(temp_dir.path().join("file1.txt"), "content").unwrap();
    fs::write(temp_dir.path().join("file2.txt"), "content").unwrap();

    let entries = bros.iterdir(&bp(temp_dir.path())).await.unwrap();

    assert_eq!(entries.len(), 2);
    assert!(entries.iter().any(|p| p.as_path().ends_with("file1.txt")));
    assert!(entries.iter().any(|p| p.as_path().ends_with("file2.txt")));
}

#[tokio::test]
async fn test_glob() {
    let temp_dir = TempDir::new().unwrap();
    let bros = LocalBros::new();

    // Create some test files
    fs::write(temp_dir.path().join("file1.txt"), "content").unwrap();
    fs::write(temp_dir.path().join("file2.txt"), "content").unwrap();
    fs::write(temp_dir.path().join("file3.md"), "content").unwrap();

    let results = bros
        .glob(&bp(temp_dir.path()), "*.txt", true)
        .await
        .unwrap();

    assert_eq!(results.len(), 2);
    assert!(results.iter().any(|p| p.as_path().ends_with("file1.txt")));
    assert!(results.iter().any(|p| p.as_path().ends_with("file2.txt")));
}

#[tokio::test]
async fn test_error_types_are_structured() {
    let temp_dir = TempDir::new().unwrap();
    let missing = temp_dir.path().join("missing.txt");
    let bros = LocalBros::new();

    // Missing file → structured NotFound in the anyhow chain, with path context.
    let err = bros.read_text(&bp(&missing)).await.unwrap_err();
    match err.downcast_ref::<BrosError>() {
        Some(BrosError::NotFound { path }) => {
            // The variant carries the real path (not an empty string).
            assert!(path.ends_with("missing.txt"), "path was {path:?}");
        }
        other => panic!("expected NotFound, got: {other:?}"),
    }
    assert!(err.to_string().contains("missing.txt"));

    // Reading a directory → NotAFile.
    let err = bros.read_text(&bp(temp_dir.path())).await.unwrap_err();
    assert!(matches!(
        err.downcast_ref::<BrosError>(),
        Some(BrosError::NotAFile { .. })
    ));

    // Exec of a missing binary → structured Exec.
    let exec_result = bros
        .exec(&["definitely-not-a-real-binary".to_string()])
        .await;
    let err = exec_result.err().unwrap();
    assert!(matches!(
        err.downcast_ref::<BrosError>(),
        Some(BrosError::Exec { .. })
    ));
}

#[tokio::test]
async fn test_remove_file() {
    let temp_dir = TempDir::new().unwrap();
    let file = temp_dir.path().join("gone.txt");
    fs::write(&file, "bye").unwrap();

    let bros = LocalBros::new();
    bros.remove(&bp(&file), false).await.unwrap();

    assert!(!file.exists());
}

#[tokio::test]
async fn test_remove_missing_is_error() {
    let temp_dir = TempDir::new().unwrap();
    let missing = temp_dir.path().join("never-was.txt");
    let bros = LocalBros::new();

    let err = bros.remove(&bp(&missing), false).await.unwrap_err();
    assert!(matches!(
        err.downcast_ref::<BrosError>(),
        Some(BrosError::NotFound { .. })
    ));
}

#[tokio::test]
async fn test_remove_nonempty_dir_without_recursive_is_error() {
    let temp_dir = TempDir::new().unwrap();
    let subdir = temp_dir.path().join("sub");
    fs::create_dir(&subdir).unwrap();
    fs::write(subdir.join("inner.txt"), "x").unwrap();

    let bros = LocalBros::new();
    let result = bros.remove(&bp(&subdir), false).await;
    assert!(
        result.is_err(),
        "remove_dir on a non-empty dir must fail, not silently wipe"
    );
    // Nothing was deleted.
    assert!(subdir.join("inner.txt").exists());
}

#[tokio::test]
async fn test_remove_dir_recursive() {
    let temp_dir = TempDir::new().unwrap();
    let tree = temp_dir.path().join("tree");
    fs::create_dir_all(tree.join("a/b")).unwrap();
    fs::write(tree.join("a/b/leaf.txt"), "deep").unwrap();

    let bros = LocalBros::new();
    bros.remove(&bp(&tree), true).await.unwrap();
    assert!(!tree.exists());
}

#[cfg(unix)]
#[tokio::test]
async fn test_remove_dangling_symlink() {
    use std::os::unix::fs::symlink;
    let temp_dir = TempDir::new().unwrap();
    let target = temp_dir.path().join("no-target");
    let link = temp_dir.path().join("dangling");
    symlink(&target, &link).unwrap();

    let bros = LocalBros::new();
    bros.remove(&bp(&link), false).await.unwrap();
    assert!(!link.exists());
    assert!(link.symlink_metadata().is_err());
}

#[tokio::test]
async fn test_rename_moves_file() {
    let temp_dir = TempDir::new().unwrap();
    let from = temp_dir.path().join("src.txt");
    let to = temp_dir.path().join("dst.txt");
    fs::write(&from, "payload").unwrap();

    let bros = LocalBros::new();
    bros.rename(&bp(&from), &bp(&to)).await.unwrap();

    assert!(!from.exists());
    assert_eq!(fs::read_to_string(&to).unwrap(), "payload");
}

#[cfg(unix)]
#[tokio::test]
async fn test_rename_overwrites_existing_dest() {
    let temp_dir = TempDir::new().unwrap();
    let from = temp_dir.path().join("src.txt");
    let to = temp_dir.path().join("dst.txt");
    fs::write(&from, "new").unwrap();
    fs::write(&to, "old").unwrap();

    let bros = LocalBros::new();
    bros.rename(&bp(&from), &bp(&to)).await.unwrap();

    // POSIX rename replaces an existing destination.
    assert_eq!(fs::read_to_string(&to).unwrap(), "new");
    assert!(!from.exists());
}

#[tokio::test]
async fn test_rename_missing_source_is_error() {
    let temp_dir = TempDir::new().unwrap();
    let from = temp_dir.path().join("nope.txt");
    let to = temp_dir.path().join("dst.txt");

    let bros = LocalBros::new();
    let err = bros.rename(&bp(&from), &bp(&to)).await.unwrap_err();
    assert!(matches!(
        err.downcast_ref::<BrosError>(),
        Some(BrosError::NotFound { .. })
    ));
}

#[tokio::test]
async fn test_read_bytes_with_limit() {
    let temp_dir = TempDir::new().unwrap();
    let file = temp_dir.path().join("data.bin");
    fs::write(&file, b"0123456789").unwrap();
    let bros = LocalBros::new();

    // Limit larger than the file: returns the whole file, no padding.
    let data = bros.read_bytes(&bp(&file), Some(100)).await.unwrap();
    assert_eq!(data, b"0123456789");

    // Limit smaller than the file: exactly the first n bytes.
    let data = bros.read_bytes(&bp(&file), Some(4)).await.unwrap();
    assert_eq!(data, b"0123");

    // Zero limit: empty.
    let data = bros.read_bytes(&bp(&file), Some(0)).await.unwrap();
    assert!(data.is_empty());

    // No limit: unchanged whole-file behavior.
    let data = bros.read_bytes(&bp(&file), None).await.unwrap();
    assert_eq!(data, b"0123456789");
}

#[tokio::test]
async fn test_read_bytes_with_limit_sparse_file() {
    let temp_dir = TempDir::new().unwrap();
    let file = temp_dir.path().join("sparse.bin");

    // 150MB sparse file: the bounded read must succeed and return only the
    // requested prefix without materializing the whole file. (This is the
    // case the old read-then-truncate implementation would have fully
    // allocated.)
    let f = File::create(&file).unwrap();
    f.set_len(150 * 1024 * 1024).unwrap();

    let bros = LocalBros::new();
    let data = bros.read_bytes(&bp(&file), Some(10)).await.unwrap();
    assert_eq!(data.len(), 10);
    assert!(data.iter().all(|&b| b == 0));
}

// ---------- matches_pattern: pure in-memory glob ----------

#[tokio::test]
async fn test_matches_pattern_nonexistent_path() {
    // The old fs-glob implementation could only answer for paths that exist
    // under CWD; matching must work for paths that don't exist yet.
    let p = BrosPath::from(std::path::PathBuf::from("/definitely/not/here/x.txt"));
    assert!(
        p.matches_pattern("/definitely/not/here/*.txt")
            .await
            .unwrap()
    );
    assert!(
        !p.matches_pattern("/definitely/not/here/*.rs")
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn test_matches_pattern_relative_and_wildcards() {
    let p = BrosPath::from(std::path::PathBuf::from("src/local.rs"));
    assert!(p.matches_pattern("src/*.rs").await.unwrap());
    assert!(p.matches_pattern("src/local.rs").await.unwrap());
    // In `matches_path`, `*` crosses path separators.
    assert!(p.matches_pattern("*.rs").await.unwrap());
    assert!(!p.matches_pattern("src/*.toml").await.unwrap());
    assert!(!p.matches_pattern("other/local.rs").await.unwrap());
    // `?` is exactly one char: "local.rs" is 8 chars, so loc + 2 + .rs fits.
    assert!(p.matches_pattern("src/loc??.rs").await.unwrap());
    assert!(!p.matches_pattern("src/loc?.rs").await.unwrap());
    // Character class that can't match.
    assert!(!p.matches_pattern("src/local[0-9].rs").await.unwrap());
}

#[tokio::test]
async fn test_matches_pattern_invalid_pattern_is_error() {
    let p = BrosPath::from(std::path::PathBuf::from("a.rs"));
    let err = p.matches_pattern("[a-z").await.unwrap_err();
    assert!(err.to_string().contains("Invalid glob pattern"));
}

// ---------- read_lines_stream: mapped errors ----------

#[tokio::test]
async fn test_read_lines_stream_missing_file_is_not_found() {
    let temp_dir = TempDir::new().unwrap();
    let missing = temp_dir.path().join("nope.txt");
    let bros = LocalBros::new();
    // A missing file must fail fast at stream creation with a mapped
    // BrosError, not surface as a bare io error mid-iteration.
    let err = match bros.read_lines_stream(&bp(&missing)).await {
        Ok(_) => panic!("expected error, got a stream"),
        Err(e) => e,
    };
    assert!(
        matches!(
            err.downcast_ref::<BrosError>(),
            Some(BrosError::NotFound { .. })
        ),
        "expected NotFound, got: {err:?}"
    );
}

#[tokio::test]
async fn test_read_lines_stream_yields_lines() {
    let temp_dir = TempDir::new().unwrap();
    let file = temp_dir.path().join("lines.txt");
    std::fs::write(&file, "a\nb\nc").unwrap();

    let bros = LocalBros::new();
    let mut stream = bros.read_lines_stream(&bp(&file)).await.unwrap();
    let mut collected = Vec::new();
    while let Some(item) = futures::StreamExt::next(&mut stream).await {
        collected.push(item.unwrap());
    }
    // "a\n", "b\n", "c" (no trailing newline on the last line).
    assert_eq!(
        collected,
        vec!["a\n".to_string(), "b\n".to_string(), "c".to_string()]
    );
}

// ---------- current.rs: task-local vs global scope ----------

// These two tests touch the process-global current-bros cell, which is
// shared across test threads — serialize them.
static CURRENT_BROS_TEST_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[tokio::test]
async fn test_current_bros_global_set_and_reset() {
    let _lock = CURRENT_BROS_TEST_LOCK.lock().await;
    // First access serves the default (local) bros.
    let default = bros::get_current_bros();

    let custom: std::sync::Arc<dyn Bros> = std::sync::Arc::new(LocalBros::new());
    let token = bros::set_current_bros(custom.clone());
    assert!(std::sync::Arc::ptr_eq(&bros::get_current_bros(), &custom));
    // The token remembers the previous global.
    assert!(std::sync::Arc::ptr_eq(token.as_ref().unwrap(), &default));

    bros::reset_current_bros(token);
    assert!(std::sync::Arc::ptr_eq(&bros::get_current_bros(), &default));
}

#[tokio::test]
async fn test_current_bros_task_local_scope() {
    let _lock = CURRENT_BROS_TEST_LOCK.lock().await;
    let default = bros::get_current_bros();
    let custom: std::sync::Arc<dyn Bros> = std::sync::Arc::new(LocalBros::new());
    let default_out = default.clone();

    bros::with_current_bros_scope(async move {
        let token = bros::set_current_bros(custom.clone());
        // Override is visible within the scope.
        assert!(std::sync::Arc::ptr_eq(&bros::get_current_bros(), &custom));
        // Resetting the token clears the task-local cell -> falls back to global.
        bros::reset_current_bros(token);
        assert!(std::sync::Arc::ptr_eq(&bros::get_current_bros(), &default));
    })
    .await;

    // The scope did not leak past the task boundary.
    assert!(std::sync::Arc::ptr_eq(
        &bros::get_current_bros(),
        &default_out
    ));
}

// ── Instance-owned CWD (docs/specs/local-bros-instance-cwd.md) ──────────

#[tokio::test]
async fn test_chdir_does_not_mutate_process_cwd() {
    let temp_dir = TempDir::new().unwrap();
    let bros = LocalBros::new();
    let process_cwd = std::env::current_dir().unwrap();

    bros.chdir(&bp(temp_dir.path())).await.unwrap();

    // The whole point of instance CWD: the host process never moves.
    assert_eq!(std::env::current_dir().unwrap(), process_cwd);
}

#[tokio::test]
async fn test_cwd_reflects_instance_cwd_after_chdir() {
    let temp_dir = TempDir::new().unwrap();
    let bros = LocalBros::new();
    let before = bros.cwd();

    bros.chdir(&bp(temp_dir.path())).await.unwrap();

    assert_eq!(bros.cwd(), bp(temp_dir.path()));
    assert_ne!(bros.cwd(), before);
}

#[tokio::test]
async fn test_relative_read_resolves_against_instance_cwd() {
    let temp_dir = TempDir::new().unwrap();
    fs::write(temp_dir.path().join("note.txt"), "hello instance").unwrap();
    let bros = LocalBros::new();

    bros.chdir(&bp(temp_dir.path())).await.unwrap();
    let content = bros.read_text(&BrosPath::new("note.txt")).await.unwrap();

    assert_eq!(content, "hello instance");
}

#[tokio::test]
async fn test_two_instances_independent_cwd() {
    let dir_a = TempDir::new().unwrap();
    let dir_b = TempDir::new().unwrap();
    fs::write(dir_a.path().join("who.txt"), "a").unwrap();
    fs::write(dir_b.path().join("who.txt"), "b").unwrap();

    let bros_a = LocalBros::with_cwd(dir_a.path());
    let bros_b = LocalBros::with_cwd(dir_b.path());
    let who = BrosPath::new("who.txt");

    // Parallel relative reads must not interfere — the regression this
    // work exists for.
    let (a, b) = futures::join!(bros_a.read_text(&who), bros_b.read_text(&who),);
    assert_eq!(a.unwrap(), "a");
    assert_eq!(b.unwrap(), "b");

    assert_eq!(bros_a.cwd(), bp(dir_a.path()));
    assert_eq!(bros_b.cwd(), bp(dir_b.path()));
}

#[tokio::test]
async fn test_chdir_missing_path_is_not_found() {
    let temp_dir = TempDir::new().unwrap();
    let bros = LocalBros::new();
    let missing = temp_dir.path().join("no-such-dir");

    let err = bros
        .chdir(&bp(&missing))
        .await
        .expect_err("chdir to a missing dir must fail");
    assert!(
        err.downcast_ref::<BrosError>()
            .is_some_and(|e| matches!(e, BrosError::NotFound { .. })),
        "expected structured NotFound, got: {err:?}",
    );
}

#[tokio::test]
async fn test_chdir_to_file_is_not_a_directory() {
    let temp_dir = TempDir::new().unwrap();
    let file = temp_dir.path().join("afile.txt");
    fs::write(&file, "x").unwrap();
    let bros = LocalBros::new();

    let err = bros
        .chdir(&bp(&file))
        .await
        .expect_err("chdir to a file must fail");
    assert!(
        err.downcast_ref::<BrosError>()
            .is_some_and(|e| matches!(e, BrosError::NotADirectory { .. })),
        "expected structured NotADirectory, got: {err:?}",
    );
}

#[tokio::test]
async fn test_relative_chdir_chains_and_normalizes() {
    let temp_dir = TempDir::new().unwrap();
    let root = temp_dir.path().to_path_buf();
    fs::create_dir_all(root.join("sub/a")).unwrap();
    fs::create_dir_all(root.join("sub/b")).unwrap();
    fs::write(root.join("sub/b/file.txt"), "found me").unwrap();

    let bros = LocalBros::with_cwd(root.clone());
    bros.chdir(&BrosPath::new("sub/a")).await.unwrap();
    bros.chdir(&BrosPath::new("../b")).await.unwrap();

    // Stored CWD is string-normalized, so `..` hops don't linger.
    assert_eq!(bros.cwd(), bp(root.join("sub/b").as_path()));
    assert_eq!(
        bros.read_text(&BrosPath::new("file.txt")).await.unwrap(),
        "found me"
    );
}

#[tokio::test]
async fn test_with_cwd_constructs_at_given_dir() {
    let temp_dir = TempDir::new().unwrap();
    fs::write(temp_dir.path().join("rooted.txt"), "rooted").unwrap();
    let bros = LocalBros::with_cwd(temp_dir.path());

    assert_eq!(bros.cwd(), bp(temp_dir.path()));
    assert_eq!(
        bros.read_text(&BrosPath::new("rooted.txt")).await.unwrap(),
        "rooted"
    );
}

#[tokio::test]
async fn test_exec_inherits_instance_cwd() {
    let temp_dir = TempDir::new().unwrap();
    let bros = LocalBros::with_cwd(temp_dir.path());

    let mut process = bros
        .exec(&["pwd".to_string(), "-P".to_string()])
        .await
        .unwrap();
    let stdout = process.stdout();
    let out = stdout.readline().await.unwrap();
    let child_cwd = String::from_utf8_lossy(&out).trim().to_string();

    // Compare against the physical path: a kernel-set CWD is the
    // symlink-resolved form (matters on macOS, where /var → /private/var).
    let expected = temp_dir
        .path()
        .canonicalize()
        .unwrap()
        .to_string_lossy()
        .to_string();
    assert_eq!(child_cwd, expected);
}

#[tokio::test]
async fn test_write_atomic_text_relative_after_chdir_lands_in_instance_cwd() {
    let temp_dir = TempDir::new().unwrap();
    let bros = LocalBros::new();

    bros.chdir(&bp(temp_dir.path())).await.unwrap();
    bros.write_atomic_text(&BrosPath::new("atomic.txt"), "atomic content")
        .await
        .unwrap();

    assert_eq!(
        fs::read_to_string(temp_dir.path().join("atomic.txt")).unwrap(),
        "atomic content"
    );
}

#[tokio::test]
async fn test_glob_relative_base_resolves_against_instance_cwd() {
    let dir_a = TempDir::new().unwrap();
    let dir_b = TempDir::new().unwrap();
    fs::write(dir_a.path().join("x.txt"), "x").unwrap();
    fs::write(dir_a.path().join("y.md"), "y").unwrap();
    fs::write(dir_b.path().join("z.txt"), "z").unwrap();

    let bros = LocalBros::with_cwd(dir_a.path());
    let results = bros.glob(&BrosPath::new("."), "*.txt", true).await.unwrap();

    assert_eq!(results.len(), 1);
    assert!(results[0].as_path().ends_with("x.txt"));
}

// ── Error chain (BROS-4 finding 6) ──────────────────────────────────────

#[tokio::test]
async fn test_error_keeps_io_source_and_real_path() {
    let temp_dir = TempDir::new().unwrap();
    let missing = temp_dir.path().join("missing.txt");
    let bros = LocalBros::new();

    let err = bros.read_text(&bp(&missing)).await.unwrap_err();
    // Both downcasts work: the structured error and the underlying io error.
    let io = err
        .downcast_ref::<std::io::Error>()
        .expect("io::Error must stay downcastable");
    assert_eq!(io.kind(), std::io::ErrorKind::NotFound);
    match err.downcast_ref::<BrosError>() {
        Some(BrosError::NotFound { path }) => {
            assert_eq!(path, &missing.to_string_lossy().to_string());
        }
        other => panic!("expected NotFound, got: {other:?}"),
    }
    // The message names the real path, not "File not found: ".
    assert_eq!(
        err.to_string(),
        format!("File not found: {}", missing.display())
    );
}

#[tokio::test]
async fn test_unmapped_io_kind_is_io_variant_with_source() {
    let temp_dir = TempDir::new().unwrap();
    let existing = temp_dir.path().join("d");
    fs::create_dir(&existing).unwrap();
    let bros = LocalBros::new();

    // AlreadyExists has no dedicated variant.
    let err = bros.mkdir(&bp(&existing), false, false).await.unwrap_err();
    match err.downcast_ref::<BrosError>() {
        Some(BrosError::Io { path }) => {
            assert_eq!(path, &existing.to_string_lossy().to_string());
        }
        other => panic!("expected Io, got: {other:?}"),
    }
    let io = err
        .downcast_ref::<std::io::Error>()
        .expect("io::Error must stay downcastable");
    assert_eq!(io.kind(), std::io::ErrorKind::AlreadyExists);
}

#[tokio::test]
async fn test_mkdir_missing_parent_is_structured_not_found() {
    let temp_dir = TempDir::new().unwrap();
    let bros = LocalBros::new();
    let path = temp_dir.path().join("nope/child");
    let err = bros.mkdir(&bp(&path), false, false).await.unwrap_err();
    assert!(
        matches!(
            err.downcast_ref::<BrosError>(),
            Some(BrosError::NotFound { .. })
        ),
        "mkdir errors must go through io_err, got: {err:?}"
    );
}

#[tokio::test]
async fn test_exec_failure_keeps_io_source() {
    let bros = LocalBros::new();
    let err = bros
        .exec(&["definitely-not-a-real-binary".to_string()])
        .await
        .err()
        .unwrap();
    assert!(matches!(
        err.downcast_ref::<BrosError>(),
        Some(BrosError::Exec { .. })
    ));
    let io = err
        .downcast_ref::<std::io::Error>()
        .expect("io::Error must stay downcastable on exec failure");
    assert_eq!(io.kind(), std::io::ErrorKind::NotFound);
}

#[tokio::test]
async fn test_read_lines_stream_midstream_error_keeps_source() {
    // Opening a directory succeeds on Linux; the first read fails EISDIR,
    // i.e. the error arrives from the stream, not from creation.
    let temp_dir = TempDir::new().unwrap();
    let bros = LocalBros::new();
    let mut stream = match bros.read_lines_stream(&bp(temp_dir.path())).await {
        Ok(s) => s,
        Err(_) => return, // platform refuses to open a directory: nothing to test
    };
    let err = futures::StreamExt::next(&mut stream)
        .await
        .expect("stream yields an error item")
        .unwrap_err();
    match err.downcast_ref::<BrosError>() {
        Some(BrosError::NotAFile { path }) => {
            assert_eq!(path, &temp_dir.path().to_string_lossy().to_string());
        }
        other => panic!("expected NotAFile with a path, got: {other:?}"),
    }
    assert!(err.downcast_ref::<std::io::Error>().is_some());
}

// ── atomic write (finding 2; probes d, e) ───────────────────────────────

#[cfg(unix)]
mod atomic_unix {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn mode_of(p: &std::path::Path) -> u32 {
        fs::metadata(p).unwrap().permissions().mode() & 0o7777
    }

    #[tokio::test]
    async fn keeps_restrictive_mode() {
        let t = TempDir::new().unwrap();
        let f = t.path().join("secret");
        fs::write(&f, b"a").unwrap();
        fs::set_permissions(&f, fs::Permissions::from_mode(0o600)).unwrap();
        LocalBros::new()
            .write_atomic_text(&bp(&f), "b")
            .await
            .unwrap();
        assert_eq!(mode_of(&f), 0o600);
        assert_eq!(fs::read_to_string(&f).unwrap(), "b");
    }

    #[tokio::test]
    async fn replaced_file_is_not_an_error_when_the_directory_cannot_be_read() {
        // Write and search only: the rename works, opening the directory to
        // fsync it does not (as root it does, so the mode would not matter).
        let t = TempDir::new().unwrap();
        let dir = t.path().join("d");
        fs::create_dir(&dir).unwrap();
        let f = dir.join("f");
        fs::write(&f, b"a").unwrap();
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o300)).unwrap();
        let result = LocalBros::new().write_atomic_text(&bp(&f), "b").await;
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
        result.unwrap();
        assert_eq!(fs::read_to_string(&f).unwrap(), "b");
    }

    #[tokio::test]
    async fn keeps_readonly_mode_and_drops_setuid() {
        let t = TempDir::new().unwrap();
        let f = t.path().join("ro");
        fs::write(&f, b"a").unwrap();
        fs::set_permissions(&f, fs::Permissions::from_mode(0o444)).unwrap();
        LocalBros::new()
            .write_atomic_bytes(&bp(&f), b"b")
            .await
            .unwrap();
        assert_eq!(mode_of(&f), 0o444);
        assert_eq!(fs::read(&f).unwrap(), b"b");

        let g = t.path().join("suid");
        fs::write(&g, b"a").unwrap();
        fs::set_permissions(&g, fs::Permissions::from_mode(0o4755)).unwrap();
        LocalBros::new()
            .write_atomic_bytes(&bp(&g), b"b")
            .await
            .unwrap();
        // Only the permission bits are kept; setuid is not.
        assert_eq!(mode_of(&g), 0o755);
    }

    #[tokio::test]
    async fn writes_through_symlink() {
        let t = TempDir::new().unwrap();
        let f = t.path().join("f");
        let l = t.path().join("l");
        fs::write(&f, b"a").unwrap();
        std::os::unix::fs::symlink(&f, &l).unwrap();
        LocalBros::new()
            .write_atomic_text(&bp(&l), "b")
            .await
            .unwrap();
        assert!(fs::symlink_metadata(&l).unwrap().file_type().is_symlink());
        assert_eq!(fs::read_to_string(&f).unwrap(), "b");
        let litter: Vec<_> = fs::read_dir(t.path()).unwrap().collect();
        assert_eq!(litter.len(), 2, "temp file left behind: {litter:?}");
    }

    #[tokio::test]
    async fn dangling_symlink_is_error_and_stays() {
        let t = TempDir::new().unwrap();
        let l = t.path().join("l");
        std::os::unix::fs::symlink(t.path().join("nowhere"), &l).unwrap();
        let err = LocalBros::new()
            .write_atomic_text(&bp(&l), "b")
            .await
            .unwrap_err();
        assert!(matches!(
            err.downcast_ref::<BrosError>(),
            Some(BrosError::NotFound { .. })
        ));
        assert!(fs::symlink_metadata(&l).unwrap().file_type().is_symlink());
        assert!(!t.path().join("nowhere").exists());
    }

    #[tokio::test]
    async fn refuses_directory_and_fifo_destinations() {
        let t = TempDir::new().unwrap();
        let d = t.path().join("d");
        fs::create_dir(&d).unwrap();
        let err = LocalBros::new()
            .write_atomic_text(&bp(&d), "b")
            .await
            .unwrap_err();
        assert!(matches!(
            err.downcast_ref::<BrosError>(),
            Some(BrosError::NotAFile { .. })
        ));
        assert!(d.is_dir());

        let fifo = t.path().join("fifo");
        let st = std::process::Command::new("mkfifo").arg(&fifo).status();
        if matches!(st, Ok(s) if s.success()) {
            let err = LocalBros::new()
                .write_atomic_text(&bp(&fifo), "b")
                .await
                .unwrap_err();
            assert!(matches!(
                err.downcast_ref::<BrosError>(),
                Some(BrosError::NotAFile { .. })
            ));
            use std::os::unix::fs::FileTypeExt;
            assert!(fs::symlink_metadata(&fifo).unwrap().file_type().is_fifo());
        }
        // Only d and (maybe) fifo remain: no temp litter.
        let n = fs::read_dir(t.path()).unwrap().count();
        assert!(n <= 2, "litter in dir: {n}");
    }

    #[tokio::test]
    async fn new_file_uses_normal_create_mode() {
        let t = TempDir::new().unwrap();
        let f = t.path().join("new");
        LocalBros::new()
            .write_atomic_text(&bp(&f), "x")
            .await
            .unwrap();
        // 0o666 & ~umask: never executable, never setuid.
        assert_eq!(mode_of(&f) & !0o666, 0);
        assert_eq!(fs::read_to_string(&f).unwrap(), "x");
    }
}

// ── read_bytes limits (finding 3; probes b, c) ──────────────────────────

#[tokio::test]
async fn test_read_bytes_huge_limit_does_not_panic() {
    let t = TempDir::new().unwrap();
    let f = t.path().join("f");
    fs::write(&f, b"hi").unwrap();
    let b = LocalBros::new();
    assert_eq!(
        b.read_bytes(&bp(&f), Some(usize::MAX)).await.unwrap(),
        b"hi"
    );
}

#[tokio::test]
async fn test_read_bytes_zero_limit_missing_file_is_not_found() {
    let t = TempDir::new().unwrap();
    let err = LocalBros::new()
        .read_bytes(&bp(&t.path().join("missing")), Some(0))
        .await
        .unwrap_err();
    assert!(matches!(
        err.downcast_ref::<BrosError>(),
        Some(BrosError::NotFound { .. })
    ));
}

#[tokio::test]
async fn test_read_bytes_zero_limit_directory_is_error() {
    let t = TempDir::new().unwrap();
    let err = LocalBros::new()
        .read_bytes(&bp(t.path()), Some(0))
        .await
        .unwrap_err();
    assert!(matches!(
        err.downcast_ref::<BrosError>(),
        Some(BrosError::NotAFile { .. })
    ));
}

// ── read_bytes_safe does not trust metadata (finding 4; probe i) ────────

#[cfg(target_os = "linux")]
#[tokio::test]
async fn test_read_bytes_safe_bounds_proc_files() {
    // /proc files report st_size 0 but yield ~1 KB of content.
    let b = LocalBros::new();
    let err = b
        .read_bytes_safe(&BrosPath::new("/proc/self/status"), Some(10))
        .await
        .expect_err("content over the limit must be refused");
    match err.downcast_ref::<BrosError>() {
        Some(BrosError::FileTooLarge { size, limit, .. }) => {
            assert_eq!(*limit, 10);
            // size is a lower bound when learnt by reading: > limit.
            assert!(*size > 10);
        }
        other => panic!("expected FileTooLarge, got {other:?}"),
    }
    // A generous limit still reads it.
    let data = b
        .read_bytes_safe(&BrosPath::new("/proc/self/status"), Some(1 << 20))
        .await
        .unwrap();
    assert!(!data.is_empty());
}

// ── chdir validates what it stores (BROS-4 finding 1; vega probe a) ─────

/// root/real/inner, root/real/sub, root/link -> real/inner.
/// `link/../sub` is real/sub for the kernel, root/sub lexically.
fn link_fixture(lexical_sub_exists: bool) -> (TempDir, std::path::PathBuf) {
    let t = TempDir::new().unwrap();
    let r = t.path().canonicalize().unwrap();
    fs::create_dir_all(r.join("real/inner")).unwrap();
    fs::create_dir_all(r.join("real/sub")).unwrap();
    if lexical_sub_exists {
        fs::create_dir_all(r.join("sub")).unwrap();
    }
    std::os::unix::fs::symlink(r.join("real/inner"), r.join("link")).unwrap();
    (t, r)
}

#[tokio::test]
async fn test_chdir_through_symlink_dotdot_missing_lexical_dir() {
    let (_t, r) = link_fixture(false);
    let b = LocalBros::with_cwd(&r);
    b.chdir(&BrosPath::new("link/../sub")).await.unwrap();
    assert!(
        b.cwd().as_path().is_dir(),
        "chdir ok but cwd does not exist: {:?}",
        b.cwd()
    );
    assert_eq!(b.cwd(), bp(&r.join("real/sub")));
}

#[tokio::test]
async fn test_chdir_through_symlink_dotdot_lands_in_validated_dir() {
    let (_t, r) = link_fixture(true);
    fs::write(r.join("real/sub/who"), "real").unwrap();
    fs::write(r.join("sub/who"), "lexical").unwrap();
    let b = LocalBros::with_cwd(&r);
    b.chdir(&BrosPath::new("link/../sub")).await.unwrap();
    // The directory the kernel validated is the one that is stored.
    assert_eq!(b.cwd(), bp(&r.join("real/sub")));
    assert_eq!(b.read_text(&BrosPath::new("who")).await.unwrap(), "real");
}

// ── glob / iterdir / with_cwd / exec (finding 5; probes f, g) ───────────

#[tokio::test]
async fn test_glob_in_cwd_with_brackets() {
    let t = TempDir::new().unwrap();
    let d = t.path().join("a[1]");
    fs::create_dir(&d).unwrap();
    fs::write(d.join("x.rs"), b"").unwrap();
    // A sibling that the unescaped class `a[1]` would match instead.
    let decoy = t.path().join("a1");
    fs::create_dir(&decoy).unwrap();
    fs::write(decoy.join("wrong.rs"), b"").unwrap();

    let b = LocalBros::with_cwd(&d);
    let hits = b.glob(&BrosPath::new("."), "*.rs", true).await.unwrap();
    assert_eq!(hits.len(), 1, "{hits:?}");
    assert!(hits[0].as_path().ends_with("x.rs"));
    assert!(hits[0].as_path().starts_with(&d));
}

#[tokio::test]
async fn test_glob_case_insensitive_stays_under_base() {
    let t = TempDir::new().unwrap();
    for name in ["Dir[1", "dir[1"] {
        let d = t.path().join(name);
        fs::create_dir(&d).unwrap();
        fs::write(d.join("a.txt"), b"").unwrap();
    }
    let b = LocalBros::with_cwd(t.path());
    let hits = b
        .glob(&BrosPath::new("Dir[1"), "*.txt", false)
        .await
        .unwrap();
    assert_eq!(hits.len(), 1, "{hits:?}");
    assert!(hits[0].as_path().starts_with(t.path().join("Dir[1")));
}

#[cfg(unix)]
#[tokio::test]
async fn test_glob_non_utf8_base_is_error() {
    use std::os::unix::ffi::OsStrExt;
    let t = TempDir::new().unwrap();
    let weird = t.path().join(std::ffi::OsStr::from_bytes(b"bad\xff"));
    fs::create_dir(&weird).unwrap();
    fs::write(weird.join("a.txt"), b"").unwrap();
    let err = LocalBros::new()
        .glob(&bp(&weird), "*.txt", true)
        .await
        .unwrap_err();
    assert!(matches!(
        err.downcast_ref::<BrosError>(),
        Some(BrosError::PathResolution { .. })
    ));
}

#[tokio::test]
async fn test_glob_absolute_pattern_ignores_base() {
    let a = TempDir::new().unwrap();
    let b = TempDir::new().unwrap();
    fs::write(b.path().join("z.txt"), b"").unwrap();
    let pattern = format!("{}/*.txt", b.path().display());
    let hits = LocalBros::with_cwd(a.path())
        .glob(&BrosPath::new("."), &pattern, true)
        .await
        .unwrap();
    assert_eq!(hits.len(), 1);
    assert!(hits[0].as_path().ends_with("z.txt"));
}

#[tokio::test]
async fn test_relative_iterdir_and_glob_return_absolute_paths() {
    // Decision: results are absolute so they stay valid if handed to
    // std::fs, which would resolve a relative path against the *process* CWD.
    let t = TempDir::new().unwrap();
    fs::write(t.path().join("x.txt"), b"").unwrap();
    let b = LocalBros::with_cwd(t.path());
    let v = b.iterdir(&BrosPath::new(".")).await.unwrap();
    assert_eq!(v.len(), 1);
    assert!(v[0].is_absolute(), "{:?}", v[0]);
    assert!(v[0].as_path().starts_with(t.path()));
    let g = b.glob(&BrosPath::new("."), "*.txt", true).await.unwrap();
    assert!(g[0].is_absolute(), "{:?}", g[0]);
}

#[tokio::test]
async fn test_with_cwd_relative_is_made_absolute() {
    let b = LocalBros::with_cwd("some/relative/dir");
    assert!(b.cwd().is_absolute(), "{:?}", b.cwd());
    assert_eq!(
        b.cwd().as_path(),
        std::path::absolute("some/relative/dir").unwrap()
    );
    // Empty path means "here".
    let e = LocalBros::with_cwd("");
    assert_eq!(e.cwd().as_path(), std::env::current_dir().unwrap());
}

#[cfg(unix)]
#[tokio::test]
async fn test_exec_relative_program_with_separator_resolves_against_instance_cwd() {
    use std::os::unix::fs::PermissionsExt;
    let t = TempDir::new().unwrap();
    fs::create_dir(t.path().join("bin")).unwrap();
    let tool = t.path().join("bin/tool.sh");
    fs::write(&tool, "#!/bin/sh\necho \"instance-tool $0\"\n").unwrap();
    fs::set_permissions(&tool, fs::Permissions::from_mode(0o755)).unwrap();
    let b = LocalBros::with_cwd(t.path());
    let mut p = b.exec(&["./bin/tool.sh".to_string()]).await.unwrap();
    let out = p.stdout().readline().await.unwrap();
    // The program name is the joined, absolute path (std leaves a relative one
    // to the platform).
    let want = format!("instance-tool {}", t.path().join("./bin/tool.sh").display());
    assert_eq!(String::from_utf8_lossy(&out).trim(), want);

    // Missing relative program: structured Exec error, io source intact.
    let err = b.exec(&["./bin/nope.sh".to_string()]).await.err().unwrap();
    assert!(matches!(
        err.downcast_ref::<BrosError>(),
        Some(BrosError::Exec { .. })
    ));
}

// ── mkdir exist_ok (finding 7; probe h) ─────────────────────────────────

#[tokio::test]
async fn test_mkdir_exist_ok_on_a_file_is_error() {
    let t = TempDir::new().unwrap();
    let f = t.path().join("f");
    fs::write(&f, b"").unwrap();
    let b = LocalBros::new();
    for parents in [false, true] {
        let err = b.mkdir(&bp(&f), parents, true).await.unwrap_err();
        assert!(
            err.downcast_ref::<std::io::Error>().is_some(),
            "parents={parents}: {err:?}"
        );
    }
}

#[cfg(unix)]
#[tokio::test]
async fn test_mkdir_exist_ok_symlink_to_dir_ok_to_file_error() {
    let t = TempDir::new().unwrap();
    let d = t.path().join("d");
    let f = t.path().join("f");
    fs::create_dir(&d).unwrap();
    fs::write(&f, b"").unwrap();
    std::os::unix::fs::symlink(&d, t.path().join("ld")).unwrap();
    std::os::unix::fs::symlink(&f, t.path().join("lf")).unwrap();
    std::os::unix::fs::symlink(t.path().join("gone"), t.path().join("dangling")).unwrap();
    let b = LocalBros::new();
    b.mkdir(&bp(&t.path().join("ld")), false, true)
        .await
        .unwrap();
    assert!(
        b.mkdir(&bp(&t.path().join("lf")), false, true)
            .await
            .is_err()
    );
    assert!(
        b.mkdir(&bp(&t.path().join("dangling")), false, true)
            .await
            .is_err()
    );
}
