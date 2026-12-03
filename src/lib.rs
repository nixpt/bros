//! bros: filesystem and process abstractions (derived from the `kaos` crate of MoonshotAI/kimi-agent-rs; see NOTICE).

pub mod error;
pub mod local;
pub mod path;

mod current;

pub use current::{
    CurrentBrosToken, get_current_bros, reset_current_bros, set_current_bros,
    with_current_bros_scope,
};
pub use error::BrosError;
pub use local::LocalBros;
pub use path::BrosPath;

use std::path::PathBuf;
use std::pin::Pin;

use anyhow::Result;
use futures::stream::Stream;

/// Default size cap for [`Bros::read_bytes_safe`] when no limit is given.
pub const DEFAULT_SAFE_READ_LIMIT: usize = 100 * 1024 * 1024;

/// A path-like argument accepted by Bros operations.
pub enum StrOrBrosPath<'a> {
    Str(&'a str),
    BrosPath(&'a BrosPath),
}

/// Async readable stream interface for Bros process IO.
#[async_trait::async_trait]
pub trait AsyncReadable: Send + Sync {
    async fn read(&mut self, n: usize) -> Result<Vec<u8>>;
    async fn readline(&mut self) -> Result<Vec<u8>>;
    fn is_eof(&self) -> bool;
}

/// Async writable stream interface for Bros process IO.
#[async_trait::async_trait]
pub trait AsyncWritable: Send + Sync {
    async fn write(&mut self, data: &[u8]) -> Result<()>;
    async fn flush(&mut self) -> Result<()>;
    async fn close(&mut self) -> Result<()>;
}

/// Process handle returned by Bros exec.
#[async_trait::async_trait]
pub trait BrosProcess: Send + Sync {
    fn pid(&self) -> u32;
    fn returncode(&mut self) -> Option<i32>;
    async fn wait(&mut self) -> Result<i32>;
    async fn kill(&mut self) -> Result<()>;
    fn stdin(&mut self) -> &mut dyn AsyncWritable;
    fn stdout(&mut self) -> &mut dyn AsyncReadable;
    fn stderr(&mut self) -> &mut dyn AsyncReadable;
    fn take_stdout(&mut self) -> Option<Box<dyn AsyncReadable>> {
        None
    }
    fn take_stderr(&mut self) -> Option<Box<dyn AsyncReadable>> {
        None
    }
}

/// Bros filesystem/process abstraction.
#[async_trait::async_trait]
pub trait Bros: Send + Sync {
    fn name(&self) -> &str;
    fn normpath(&self, path: &StrOrBrosPath<'_>) -> BrosPath;
    fn home(&self) -> BrosPath;
    fn cwd(&self) -> BrosPath;
    /// Change the current working directory. The semantics are backend-
    /// specific; `LocalBros` scopes the CWD to the *instance* — `chdir`
    /// never mutates the process CWD, and relative paths in every
    /// operation of that instance resolve against it.
    async fn chdir(&self, path: &BrosPath) -> Result<()>;
    async fn stat(&self, path: &BrosPath, follow_symlinks: bool) -> Result<StatResult>;
    async fn iterdir(&self, path: &BrosPath) -> Result<Vec<BrosPath>>;
    async fn glob(
        &self,
        path: &BrosPath,
        pattern: &str,
        case_sensitive: bool,
    ) -> Result<Vec<BrosPath>>;
    async fn read_bytes(&self, path: &BrosPath, limit: Option<usize>) -> Result<Vec<u8>>;
    /// Read at most `limit` bytes (default [`DEFAULT_SAFE_READ_LIMIT`]);
    /// more is `BrosError::FileTooLarge`. `size` there is exact when the
    /// backend knew it up front, otherwise a lower bound (`limit + 1`).
    /// Default: `read_bytes(limit + 1)` and a length check.
    async fn read_bytes_safe(&self, path: &BrosPath, limit: Option<usize>) -> Result<Vec<u8>> {
        let max = limit.unwrap_or(DEFAULT_SAFE_READ_LIMIT);
        let data = self.read_bytes(path, Some(max.saturating_add(1))).await?;
        if data.len() > max {
            return Err(anyhow::Error::new(BrosError::FileTooLarge {
                path: path.to_string_lossy().to_string(),
                size: data.len() as u64,
                limit: max,
            }));
        }
        Ok(data)
    }
    async fn read_text(&self, path: &BrosPath) -> Result<String>;
    async fn read_lines(&self, path: &BrosPath) -> Result<Vec<String>>;
    async fn read_lines_stream(&self, path: &BrosPath) -> Result<LineStream>;
    async fn write_bytes(&self, path: &BrosPath, data: &[u8]) -> Result<usize>;
    async fn write_text(&self, path: &BrosPath, data: &str, append: bool) -> Result<usize>;
    /// Atomic replace. Default: unsupported (never a silent non-atomic write).
    async fn write_atomic_text(&self, _path: &BrosPath, _data: &str) -> Result<usize> {
        Err(unsupported("write_atomic_text"))
    }
    /// Atomic replace. Default: unsupported (never a silent non-atomic write).
    async fn write_atomic_bytes(&self, _path: &BrosPath, _data: &[u8]) -> Result<usize> {
        Err(unsupported("write_atomic_bytes"))
    }
    /// Sequential `write_text` per file; not atomic as a group.
    async fn batch_write(&self, files: &[(&BrosPath, &str)]) -> Result<Vec<Result<usize>>> {
        let mut results = Vec::with_capacity(files.len());
        for (path, content) in files {
            results.push(self.write_text(path, content, false).await);
        }
        Ok(results)
    }
    /// Sequential `read_text` per path.
    async fn batch_read_text(&self, paths: &[&BrosPath]) -> Result<Vec<Result<String>>> {
        let mut results = Vec::with_capacity(paths.len());
        for path in paths {
            results.push(self.read_text(path).await);
        }
        Ok(results)
    }
    async fn mkdir(&self, path: &BrosPath, parents: bool, exist_ok: bool) -> Result<()>;
    /// Remove a file, directory, or symlink. `recursive` removes a directory
    /// tree (Python `os.rmdir` vs `shutil.rmtree`); for a plain file the flag
    /// is ignored. A missing path is an error.
    /// Default: unsupported.
    async fn remove(&self, _path: &BrosPath, _recursive: bool) -> Result<()> {
        Err(unsupported("remove"))
    }
    /// Rename/move a path (Python `Path.rename` / `os.rename` semantics).
    /// Atomic on the same filesystem; overwrites an existing destination on
    /// POSIX.
    /// Default: unsupported.
    async fn rename(&self, _from: &BrosPath, _to: &BrosPath) -> Result<()> {
        Err(unsupported("rename"))
    }
    async fn exec(&self, args: &[String]) -> Result<Box<dyn BrosProcess>>;
}

fn unsupported(operation: &str) -> anyhow::Error {
    anyhow::Error::new(BrosError::Unsupported {
        operation: operation.to_string(),
    })
}

/// Stat result compatible with Python fields.
#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
pub struct StatResult {
    pub st_mode: u32,
    pub st_ino: u64,
    pub st_dev: u64,
    pub st_nlink: u64,
    pub st_uid: u32,
    pub st_gid: u32,
    pub st_size: u64,
    pub st_atime: f64,
    pub st_mtime: f64,
    pub st_ctime: f64,
}

pub type LineStream = Pin<Box<dyn Stream<Item = Result<String>> + Send>>;

/// Helper to map string/BrosPath to BrosPath.
pub fn normalize_path_arg(arg: &StrOrBrosPath<'_>) -> BrosPath {
    match arg {
        StrOrBrosPath::Str(s) => BrosPath::from(PathBuf::from(s)),
        StrOrBrosPath::BrosPath(p) => (*p).clone(),
    }
}

pub fn normpath(path: &StrOrBrosPath<'_>) -> BrosPath {
    get_current_bros().normpath(path)
}

pub fn gethome() -> BrosPath {
    get_current_bros().home()
}

pub fn getcwd() -> BrosPath {
    get_current_bros().cwd()
}

pub async fn chdir(path: &BrosPath) -> Result<()> {
    get_current_bros().chdir(path).await
}

pub async fn stat(path: &BrosPath, follow_symlinks: bool) -> Result<StatResult> {
    get_current_bros().stat(path, follow_symlinks).await
}

pub async fn iterdir(path: &BrosPath) -> Result<Vec<BrosPath>> {
    get_current_bros().iterdir(path).await
}

pub async fn glob(path: &BrosPath, pattern: &str, case_sensitive: bool) -> Result<Vec<BrosPath>> {
    get_current_bros().glob(path, pattern, case_sensitive).await
}

pub async fn read_bytes(path: &BrosPath, limit: Option<usize>) -> Result<Vec<u8>> {
    get_current_bros().read_bytes(path, limit).await
}

pub async fn read_text(path: &BrosPath) -> Result<String> {
    get_current_bros().read_text(path).await
}

pub async fn read_lines(path: &BrosPath) -> Result<Vec<String>> {
    get_current_bros().read_lines(path).await
}

pub async fn read_lines_stream(path: &BrosPath) -> Result<LineStream> {
    get_current_bros().read_lines_stream(path).await
}

pub async fn write_bytes(path: &BrosPath, data: &[u8]) -> Result<usize> {
    get_current_bros().write_bytes(path, data).await
}

pub async fn write_text(path: &BrosPath, data: &str, append: bool) -> Result<usize> {
    get_current_bros().write_text(path, data, append).await
}

pub async fn mkdir(path: &BrosPath, parents: bool, exist_ok: bool) -> Result<()> {
    get_current_bros().mkdir(path, parents, exist_ok).await
}

pub async fn remove(path: &BrosPath, recursive: bool) -> Result<()> {
    get_current_bros().remove(path, recursive).await
}

pub async fn rename(from: &BrosPath, to: &BrosPath) -> Result<()> {
    get_current_bros().rename(from, to).await
}

pub async fn exec(args: &[String]) -> Result<Box<dyn BrosProcess>> {
    get_current_bros().exec(args).await
}
