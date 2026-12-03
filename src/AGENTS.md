# Bros Core Notes

## Scope

- `lib.rs`: core `Bros` trait, `BrosProcess`, and top-level helpers.
- `current.rs`: task-local override + global fallback for current Bros.
- `local.rs`: LocalBros implementation (filesystem + process).
- `path.rs`: `BrosPath` utility wrapper around `PathBuf`.

## Current Bros

- Use `with_current_bros_scope` for task-local overrides.
- `get_current_bros` falls back to global default (LocalBros) if no task-local value.

## Stat Semantics

- `StatResult` fields follow Python `os.stat_result` shape.
- On Unix, use `MetadataExt`; on non-Unix, fill available fields and infer `st_mode`.

## BrosPath

- `canonical()` uses current Bros `cwd()` + `normpath()` (no symlink resolution).
- `expanduser()` replaces leading `~` using Bros home.
- `read_lines_stream()` yields newline-normalized lines (universal newline behavior).

## Process IO

- `BrosProcess::take_stdout()` / `take_stderr()` allow moving pipes for concurrent reads.
- `stdout()` / `stderr()` fall back to empty readers if streams are already taken.
