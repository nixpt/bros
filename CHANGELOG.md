# Changelog

All notable changes to bros are recorded here. Format loosely follows
[Keep a Changelog](https://keepachangelog.com/); dates in UTC, versions match the `v*` git tags.
Started at 0.3.0; earlier versions are in the git history only.

## [Unreleased]

### Changed
- **License: Apache-2.0 only** (was `MIT OR Apache-2.0`). bros is derived from the Apache-2.0 `kaos` crate of
  MoonshotAI/kimi-agent-rs, whose code can't be offered under MIT. Added `LICENSE` (upstream's, verbatim) and
  `NOTICE` (upstream credit, nixpt's modifications, upstream's NOTICE). The README said "MIT"; corrected.

## [0.3.0] - 2026-12-02

One PR since 0.2.2 (#4, BROS-4). It changes behaviour and the public API, hence the minor bump.
The release workflow tagged `v0.3.0` on 992f549 (main after #3); this changelog was written for it and
landed afterwards.

### Changed (behaviour): read before upgrading
- **`LocalBros` has its own working directory and never touches the process CWD (#4).** `chdir`
  used to move the process CWD and `cwd()` read it back. Now each `LocalBros` keeps its own.
  **Callers that pass relative paths see a change:** relative `iterdir`, `glob` and `exec` resolve
  against the instance CWD, not the process CWD, and `iterdir`/`glob` return absolute paths.
  `with_cwd(rel)` makes the path absolute when it is built.
- `chdir` stores the canonicalized directory it validated, so after a `chdir`, `cwd()` has no
  symlinks (a symlinked work dir shows its target).
- `exec`: a relative program is joined onto the instance CWD (the child's `argv[0]` is absolute);
  bare names still use `PATH`. A process killed by a signal reports `128 + signal`, not 0.
- `glob`: the base is matched literally and results stay under it lexically (a pattern with `..`
  can still go above it); a non-UTF-8 base is an error. `matches_pattern` runs in memory, not on
  the filesystem.
- `mkdir(exist_ok)` accepts only an existing directory, not an existing file.
- `read_lines_to_string` returns the exact bytes (no doubled newlines).

### Changed (API)
- `Bros` trait: `remove` and `rename` added. `read_bytes_safe`, `write_atomic_*` and `batch_*`
  have default bodies; the defaults of `remove`, `rename` and `write_atomic_*` return
  `Unsupported` rather than doing a weaker write.
- `BrosError` keeps the `io::Error` (both downcast) and the real paths; new `Io` and `Unsupported`
  variants (the enum is not `#[non_exhaustive]`); `From<io::Error>` and `From<anyhow::Error>` for
  `BrosError` removed, use the new `from_io` and `exec_io_err` helpers.
- `with_bros` and `with_local_bros` removed (unused, not panic-safe).
- The `tokio` `signal` feature is no longer enabled.

### Fixed
- `write_atomic_*` keeps the file mode (never wider), writes through a symlink (a dangling link is
  an error), refuses a non-regular destination, uses a `create_new` temp with unique names and
  bounded retries, fsyncs the file and (best effort) the directory. Owner, ACLs, xattrs, hard
  links and setuid are not kept.
- `read_bytes(Some(n))` reads at most `n` bytes and reserves at most 64 KiB; a missing file or a
  directory is an error. `read_bytes_safe` reads bounded at `limit + 1` instead of trusting metadata
  (`FileTooLarge.size` is then a lower bound).
- Three silent failures: doubled newlines, `mkdir(exist_ok)` swallowing every error, signal kills
  reported as success.
- `io_err` takes `&Path` (no implicit `Sized` bound).

### Added
- Safe, atomic and batch file operations, the `BrosError` type, and integration tests (81 tests).
