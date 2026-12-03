# bros - Rust Systems Library

`bros` is a minimal, high-performance systems library for Rust that provides cross-platform abstractions for file operations, process execution, and path manipulation. Designed for CLI tools and system utilities, `bros` emphasizes safety, reliability, and performance.

## Features

- **Cross-platform path normalization** - Consistent path handling across Windows, macOS, and Linux
- **Memory safety bounds checking** - Prevents accidental file overloads with configurable limits
- **Atomic file operations** - Safe write operations that prevent partial writes
- **Batch operations** - Efficiently process multiple files in a single operation
- **Async stream utilities** - Memory-efficient streaming of large files
- **Cross-platform process execution** - Unified interface for spawning and managing subprocesses
- **Robust error handling** - Comprehensive error types with clear diagnostics

## Installation

Add to your `Cargo.toml`:

```toml
[dependencies]
bros = "0.1"
```

## Usage

### Basic File Operations

```rust
use bros::{Bros, BrosPath};
use std::path::Path;

async fn example() -> Result<(), Box<dyn std::error::Error>> {
    let bros = bros::LocalBros::new();
    
    // Write text to a file
    bros.write_text(&BrosPath::from("test.txt"), "Hello, world!", false).await?;
    
    // Read text from a file
    let content = bros.read_text(&BrosPath::from("test.txt")).await?;
    println!("Content: {}", content);
    
    // Create a directory
    bros.mkdir(&BrosPath::from("data"), true, false).await?;
    
    Ok(())
}
```

### Safe File Reading with Bounds Checking

```rust
use bros::{Bros, BrosPath};

async fn safe_read() -> Result<(), Box<dyn std::error::Error>> {
    let bros = bros::LocalBros::new();
    
    // Read with a 10MB limit
    let data = bros.read_bytes_safe(&BrosPath::from("large_file.bin"), Some(10 * 1024 * 1024)).await?;
    println!("Read {} bytes", data.len());
    
    // This will fail if file exceeds 100MB (default limit)
    let data = bros.read_bytes_safe(&BrosPath::from("very_large_file.bin"), None).await?;
    
    Ok(())
}
```

### Atomic File Writes

```rust
use bros::{Bros, BrosPath};

async fn atomic_write() -> Result<(), Box<dyn std::error::Error>> {
    let bros = bros::LocalBros::new();
    
    // Atomic write - ensures file is never in a partially written state
    bros.write_atomic_text(&BrosPath::from("config.json"), "{\"version\": \"1.0\"}").await?;
    
    Ok(())
}
```

### Batch Operations

```rust
use bros::{Bros, BrosPath};

async fn batch_operations() -> Result<(), Box<dyn std::error::Error>> {
    let bros = bros::LocalBros::new();
    
    // Batch write multiple files
    let files = vec![
        (&BrosPath::from("file1.txt"), "content1"),
        (&BrosPath::from("file2.txt"), "content2"),
        (&BrosPath::from("file3.txt"), "content3"),
    ];
    
    let results = bros.batch_write(&files).await?;
    for result in &results {
        if let Err(e) = result {
            eprintln!("Failed to write file: {}", e);
        }
    }
    
    // Batch read multiple files
    let paths = vec![
        &BrosPath::from("file1.txt"),
        &BrosPath::from("file2.txt"),
        &BrosPath::from("file3.txt"),
    ];
    
    let results = bros.batch_read_text(&paths).await?;
    for result in &results {
        if let Ok(content) = result {
            println!("File content: {}", content);
        }
    }
    
    Ok(())
}
```

### Process Execution

```rust
use bros::{Bros, BrosPath};

async fn execute_process() -> Result<(), Box<dyn std::error::Error>> {
    let bros = bros::LocalBros::new();
    
    // Execute a command
    let args = vec!["echo".to_string(), "Hello, world!".to_string()];
    let mut process = bros.exec(&args).await?;
    
    // Read output
    let output = process.stdout().readline().await?;
    let output_str = String::from_utf8_lossy(&output);
    println!("Output: {}", output_str.trim());
    
    // Wait for process to complete
    let exit_code = process.wait().await?;
    println!("Exit code: {}", exit_code);
    
    Ok(())
}
```

## API Reference

### `LocalBros`

The primary implementation of the `Bros` trait for local file system operations.

Each instance carries its **own CWD**. `chdir` updates instance state only —
it never calls `std::env::set_current_dir`, so the host process's working
directory is never mutated as a side effect. Relative paths in every
operation resolve against the instance CWD, and `exec` children inherit it.
Two `LocalBros` instances can therefore operate in different directories in
parallel. Construct one at an explicit directory with `LocalBros::with_cwd`
(a relative path is made absolute at construction).

Behaviour worth knowing:

- `chdir` stores the canonical (symlink-free) directory it validated, so
  `cwd()` is physical after a `chdir`, like `getcwd(2)`. `new` and
  `with_cwd` store the path as given (only made absolute).
- `iterdir` and `glob` return **absolute** paths, also for a relative
  argument (a relative result handed to `std::fs` would silently mean the
  *process* CWD). `glob` treats the base directory literally (`[`, `*`, `?`
  in it are escaped); a relative pattern may use `..` to go above it; an absolute pattern
  ignores the base; a base that is not valid UTF-8 is an error.
- `exec`: a relative program containing `/` resolves against the instance
  CWD (the child's `argv[0]` is then that absolute path); a bare name is looked up in `PATH` (relative `PATH` entries are
  undefined).
- `mkdir(exist_ok = true)` accepts only an existing directory (or a symlink
  to one), never a file.

#### Methods

- `write_text(path: &BrosPath, data: &str, append: bool) -> Result<usize>`
  Write text to a file. Set `append=true` to append to existing content.

- `write_atomic_text(path: &BrosPath, data: &str) -> Result<usize>`
  Write text atomically using a temporary file (`create_new`, fsync, rename,
  best-effort fsync of the directory). A symlink destination is written through; a
  destination that is not a regular file is refused. An existing file keeps
  its permission bits (never wider). Owner, ACLs, xattrs, hard links and
  setuid/setgid bits are **not** preserved.

- `write_atomic_bytes(path: &BrosPath, data: &[u8]) -> Result<usize>`
  Write bytes atomically using a temporary file.

- `read_bytes_safe(path: &BrosPath, limit: Option<usize>) -> Result<Vec<u8>>`
  Read bytes with a safety limit (default 100MB). Returns `FileTooLarge` if the file exceeds the limit. The read itself is bounded at `limit + 1` bytes, so files that report size 0 (`/proc`, devices) are bounded too; `size` in the error is then a lower bound.

- `batch_write(files: &[(&BrosPath, &str)]) -> Result<Vec<Result<usize>>>`
  Write multiple files one after another (plain `write_text`; **not** atomic as a group). Per-file results are returned.

- `batch_read_text(paths: &[&BrosPath]) -> Result<Vec<Result<String>>>`
  Read text from multiple files in a single operation.

- `mkdir(path: &BrosPath, parents: bool, exist_ok: bool) -> Result<()>`
  Create a directory. Set `parents=true` to create parent directories as needed. Set `exist_ok=true` to ignore if directory already exists.

- `exec(args: &[String]) -> Result<Box<dyn BrosProcess>>`
  Execute a command with the provided arguments.

### `BrosPath`

A path type that provides cross-platform path normalization.

### `StrOrBrosPath`

A type that accepts either a string or a `BrosPath` for method parameters.

## Error Handling

`bros` returns `anyhow::Result` from all fallible operations, with the
structured `BrosError` enum attached as the error source:

```rust
use bros::{Bros, BrosError, BrosPath, LocalBros};

let bros = LocalBros::new();
let err = bros.read_text(&BrosPath::from("/no/such/file")).await.unwrap_err();

// Pattern-match on the structured error
match err.downcast_ref::<BrosError>() {
    Some(BrosError::NotFound { .. }) => println!("file missing"),
    Some(BrosError::FileTooLarge { size, limit, .. }) => {
        println!("file too large: {size} > {limit}")
    }
    _ => println!("other error: {err}"),
}
```

The error is the original `std::io::Error` with the `BrosError` as its
context, so both `err.downcast_ref::<BrosError>()` and
`err.downcast_ref::<std::io::Error>()` work, and the variant and
`err.to_string()` carry the real path. I/O kinds without a dedicated variant
are `BrosError::Io { path }`.

### Implementing `Bros` for another backend

`read_bytes_safe`, `write_atomic_text`, `write_atomic_bytes`, `batch_write`,
`batch_read_text`, `remove` and `rename` have default bodies: the batch ones
and `read_bytes_safe` are built on the single operations, the others return
`BrosError::Unsupported` ("not supported by this backend"), never a silent
non-atomic write.

## Design Philosophy

- **Minimal**: Only include what's necessary for systems programming
- **Safe**: Prevent common pitfalls like file corruption and memory exhaustion
- **Fast**: Optimized for performance with async operations
- **Cross-platform**: Consistent behavior across all major operating systems
- **Reliable**: Atomic operations ensure data integrity

## License

Apache License 2.0. See [LICENSE](LICENSE) and [NOTICE](NOTICE).

## Acknowledgments

bros is derived from the `kaos` crate of
[MoonshotAI/kimi-agent-rs](https://github.com/MoonshotAI/kimi-agent-rs) (Apache-2.0); see [NOTICE](NOTICE).

Inspired by the Unix philosophy of small, focused tools that do one thing well.

## Contributing

Contributions are welcome! Please open an issue or pull request on GitHub.