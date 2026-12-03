# Spec: `LocalBros` instance-owned CWD (closes audit item #7)

**Status:** approved
**Date:** 2026-02-07
**Scope:** `src/local.rs`, `src/lib.rs` (trait doc only), `tests/test_local.rs`, `README.md`

## Problem

`LocalBros` is a stateless unit struct. `chdir` calls
`std::env::set_current_dir`, and `cwd()` reads
`std::env::current_dir` — both **process-global** state. Consequences:

1. Two `LocalBros` instances cannot operate in different directories in
   parallel — a `chdir` on one silently moves the other.
2. `LocalBros` embedded in a larger process mutates that process's CWD as a
   side effect — the classic footgun: an unrelated relative-path operation
   elsewhere in the process now resolves differently.
3. Relative `BrosPath`s passed to file operations resolve against the
   *process* CWD (tokio fs does it implicitly), while `BrosPath::canonical()`
   resolves against `get_current_bros().cwd()` — the same value today only by
   coincidence of #2, not by design.

## Decision (option b from the audit)

`LocalBros` carries an **explicit CWD** as instance state. `chdir` updates
*that*; the process CWD is never touched. Relative paths in every `Bros`
operation resolve against the instance CWD.

Rejected:

- **(a) leave + document** — the footgun remains; parallel use is broken.
- **(c) `LocalBros::with_cwd` only, `chdir` still global** — same footgun,
  just optional.

## Design

### `LocalBros` shape

```rust
pub struct LocalBros {
    cwd: std::sync::RwLock<PathBuf>,
}
```

- `std::sync::RwLock` (not tokio): `cwd()` is a sync method and the critical
  section is a `PathBuf` clone — never across an await.
- Lock poisoning: `unwrap()` — the lock is held only for the clone/assign,
  matching `current.rs`'s existing style.

### Constructors

- `LocalBros::new()` — CWD = process CWD at construction time
  (`std::env::current_dir()`, fallback `.` as today).
- `LocalBros::with_cwd(path)` — CWD = the given path, no validation
  (a `chdir` to it will validate; constructing with a not-yet-existing dir is
  legitimate, e.g. a dir a step later `mkdir`s).
- `Default` — same as `new()`.

### Resolution rule

New private helper:

```rust
fn resolve(&self, path: &BrosPath) -> PathBuf {
    if path.is_absolute() { path.as_path().to_path_buf() }
    else { self.cwd_path().join(path.as_path()) }
}
```

Every filesystem operation in the `Bros` impl resolves its argument(s)
through `resolve` before touching tokio fs:

`stat`, `iterdir`, `glob` (search base), `read_bytes`, `read_bytes_safe`,
`read_text`, `read_lines`, `read_lines_stream` (open **and** the error-context
path kept in the `'static` unfold state), `write_bytes`, `write_text`,
`write_atomic_text`/`write_atomic_bytes` (resolve *before* handing to
`write_atomic_impl`, so the temp file lands next to the resolved target),
`mkdir`, `remove`, `rename` (both endpoints).

`io_err` error context then carries the **resolved** (absolute) path —
strictly more informative than the original relative one.

### `chdir`

```rust
async fn chdir(&self, path: &BrosPath) -> Result<()> {
    let target = self.resolve(path);          // relative → vs instance CWD
    let meta = io_err(path, fs::metadata(&target).await)?; // follows symlinks, like chdir(2)
    if !meta.is_dir() { return Err(NotADirectory { path: target }); }
    *self.cwd.write().unwrap() = target;
    Ok(())
}
```

- No `std::env::set_current_dir`. Ever.
- Missing path → `NotFound` (via `io_err`, same as today's behavior where
  `set_current_dir` failed).
- Symlink to a dir → accepted (chdir(2) follows). Plain file → new
  structured `BrosError::NotADirectory`.
- The stored CWD is **string-normalized** with the existing pure
  `normalize_path` helper (no fs access, no symlink resolution) so
  `cwd()` reports a clean path after `..` hops. `chdir` stays cheap and
  `cwd()` output stays predictable.

### `cwd()`

Returns the instance CWD (clone of the locked `PathBuf`). The
`BrosPath::canonical()` free path now follows `chdir` *by construction*,
not by process-global coincidence.

### `exec`

`Command::current_dir(instance CWD)` — the subprocess sees the same
directory the instance sees. Without this, `exec` would be the one
operation ignoring the instance CWD, which is exactly the inconsistency this
spec exists to remove.

### Unchanged

- `normpath` stays a **pure string** transform (Python `os.path.normpath`
  semantics) — no CWD, no fs.
- `home()` unchanged (process home).
- Trait signature unchanged: `chdir(&self, &BrosPath)`; the doc comment is
  updated to state instance-scoped semantics and that `LocalBros` never
  mutates the process CWD.
- `write_atomic_impl`'s internal `LocalBros::new()` for the rename stays —
  paths handed to it are absolute after resolution.
- `current.rs` scoping machinery untouched.

## Behavior changes (intended)

| Operation | Before | After |
|---|---|---|
| `chdir` | mutates process CWD | updates instance state only |
| `cwd` | process CWD | instance CWD (== process CWD until first `chdir`) |
| relative fs ops | resolve vs process CWD | resolve vs instance CWD |
| `glob` with relative base | results relative to process CWD | base resolved to instance CWD, results absolute |
| `exec` child CWD | process CWD | instance CWD |

Code that only ever uses **absolute** paths is unaffected except that
`chdir` no longer has process-wide side effects.

## Tests (add to `tests/test_local.rs`)

1. `chdir` does **not** mutate the process CWD.
2. `cwd()` reflects the instance CWD after `chdir`.
3. Relative reads resolve against the instance CWD (`chdir` into tempdir,
   `read_text("file.txt")`).
4. Two instances, different CWDs, `join!`d: each relative read resolves
   independently (the parallel-use regression this spec exists for).
5. `chdir` to a missing path → error; to a regular file →
   `NotADirectory`.
6. Relative `chdir` chains from the current instance CWD (`a/b` then `../c`).
7. `with_cwd` constructs an instance rooted at the given dir.
8. `exec(["pwd"])` output equals the instance CWD.
9. `write_atomic_text` with a relative path after `chdir` lands in the
   instance CWD.
10. `glob` with a relative base resolves against the instance CWD.

## Out of scope

- Canonicalizing/symlink-resolving the stored CWD (see `chdir` note).
- Task-local CWD (a `LocalBros` *instance* is the unit of CWD;
  `with_current_bros_scope` already handles instance selection).
- A `Bros`-trait-level CWD abstraction (other backends may have no notion of
  one; `LocalBros` documents the semantics).

## Revised 2026-11-24 (BROS-4 review)

The text above is the original design; where it differs, this section wins.

- **`chdir` stores the canonical path** (`fs::canonicalize`, then the
  directory check on that same path), not the lexically normalized one. The
  lexical form could differ from what the kernel validated (`link/../sub`).
  `cwd()` is now physical after a `chdir`, like `getcwd(2)` (`new` and
  `with_cwd` store the path as given). This reverses the "Canonicalizing
  ... stored CWD" out-of-scope item and the string-normalization note.
- **`with_cwd(relative)`** is made absolute at construction
  (`std::path::absolute`); an empty path means the process CWD.
- **`write_atomic_impl`** no longer builds a `LocalBros` or goes through the
  trait; it uses tokio fs directly.
- **`glob`**: the base is escaped (`glob::Pattern::escape`), only results
  lexically under it are kept (a pattern with `..` may go above it), an absolute pattern ignores the base, a non-UTF-8 base
  is an error. `iterdir`/`glob` results stay absolute for relative arguments.
- **`exec`**: a relative program containing a separator resolves against the
  instance CWD; a bare name uses `PATH`.
