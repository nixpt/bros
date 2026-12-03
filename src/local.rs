use std::collections::VecDeque;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Result, anyhow};
use futures::stream;
use tokio::fs;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::process::Command;

use crate::error::{BrosError, io_err};
use crate::{
    AsyncReadable, AsyncWritable, Bros, BrosPath, BrosProcess, DEFAULT_SAFE_READ_LIMIT, LineStream,
    StatResult, StrOrBrosPath,
};

#[cfg(unix)]
use std::os::unix::fs::{MetadataExt, PermissionsExt};
#[cfg(unix)]
use std::os::unix::process::ExitStatusExt;
#[cfg(not(unix))]
use std::time::{SystemTime, UNIX_EPOCH};

/// Convert an `ExitStatus` to an exit code, preserving POSIX signal
/// semantics instead of reporting `0` for a signal-killed process.
///
/// A normally-exiting process yields its code. One killed by a signal yields
/// `128 + signal` (the convention shells use); anything else (should not
/// happen) yields `-1`. A non-clean exit is never reported as `0`.
fn exit_code_from_status(status: std::process::ExitStatus) -> i32 {
    if let Some(code) = status.code() {
        return code;
    }
    #[cfg(unix)]
    if let Some(sig) = status.signal() {
        return 128 + sig;
    }
    -1
}

/// A `Bros` implementation backed by the local filesystem.
///
/// Each instance carries its **own CWD**: `chdir` updates instance state
/// only and never touches the process CWD (`std::env::set_current_dir` is
/// not called). Relative paths in every operation resolve against the
/// instance CWD, and `exec` children inherit it as their working
/// directory. Two `LocalBros` instances can therefore operate in
/// different directories in parallel without interfering.
pub struct LocalBros {
    cwd: std::sync::RwLock<PathBuf>,
}

impl LocalBros {
    /// Create an instance rooted at the process CWD.
    pub fn new() -> Self {
        Self {
            cwd: std::sync::RwLock::new(
                std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
            ),
        }
    }

    /// Create an instance rooted at `path`. The path is not validated here
    /// — a later `chdir`/operation will surface a missing directory.
    ///
    /// A relative `path` is made absolute **now**, against the process CWD
    /// at construction (`std::path::absolute`: no symlink resolution, `..`
    /// is kept), so the instance never depends on the process CWD again.
    /// An empty path means the process CWD.
    pub fn with_cwd<P: AsRef<Path>>(path: P) -> Self {
        let p = path.as_ref();
        let abs = if p.as_os_str().is_empty() {
            std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
        } else {
            std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf())
        };
        Self {
            cwd: std::sync::RwLock::new(abs),
        }
    }

    /// The instance CWD (see `Bros::cwd`).
    fn cwd_path(&self) -> PathBuf {
        self.cwd.read().unwrap().clone()
    }

    /// Resolve `path` against the instance CWD. Absolute paths pass
    /// through unchanged.
    fn resolve(&self, path: &BrosPath) -> PathBuf {
        if path.is_absolute() {
            path.as_path().to_path_buf()
        } else {
            self.cwd_path().join(path.as_path())
        }
    }
}

impl Default for LocalBros {
    fn default() -> Self {
        Self::new()
    }
}

struct LocalProcess {
    child: tokio::process::Child,
    stdin: StdIoWriter<tokio::process::ChildStdin>,
    stdout: Option<StdIoReader<tokio::process::ChildStdout>>,
    stderr: Option<StdIoReader<tokio::process::ChildStderr>>,
    null_stdout: StdIoReader<tokio::io::Empty>,
    null_stderr: StdIoReader<tokio::io::Empty>,
    exit_status: Option<i32>,
}

#[async_trait::async_trait]
impl BrosProcess for LocalProcess {
    fn pid(&self) -> u32 {
        self.child.id().unwrap_or(0)
    }

    fn returncode(&mut self) -> Option<i32> {
        if self.exit_status.is_some() {
            return self.exit_status;
        }
        if let Ok(Some(status)) = self.child.try_wait() {
            self.exit_status = Some(exit_code_from_status(status));
        }
        self.exit_status
    }

    async fn wait(&mut self) -> Result<i32> {
        let status = self.child.wait().await?;
        let code = exit_code_from_status(status);
        self.exit_status = Some(code);
        Ok(code)
    }

    async fn kill(&mut self) -> Result<()> {
        self.child.kill().await.map_err(|e| anyhow!(e))
    }

    fn stdin(&mut self) -> &mut dyn AsyncWritable {
        &mut self.stdin
    }

    fn stdout(&mut self) -> &mut dyn AsyncReadable {
        self.stdout
            .as_mut()
            .map(|stream| stream as &mut dyn AsyncReadable)
            .unwrap_or(&mut self.null_stdout)
    }

    fn stderr(&mut self) -> &mut dyn AsyncReadable {
        self.stderr
            .as_mut()
            .map(|stream| stream as &mut dyn AsyncReadable)
            .unwrap_or(&mut self.null_stderr)
    }

    fn take_stdout(&mut self) -> Option<Box<dyn AsyncReadable>> {
        self.stdout
            .take()
            .map(|stream| Box::new(stream) as Box<dyn AsyncReadable>)
    }

    fn take_stderr(&mut self) -> Option<Box<dyn AsyncReadable>> {
        self.stderr
            .take()
            .map(|stream| Box::new(stream) as Box<dyn AsyncReadable>)
    }
}

struct StdIoReader<T>
where
    T: AsyncRead + Unpin + Send,
{
    inner: BufReader<T>,
    eof: bool,
}

impl<T> StdIoReader<T>
where
    T: AsyncRead + Unpin + Send,
{
    fn new(inner: T) -> Self {
        Self {
            inner: BufReader::new(inner),
            eof: false,
        }
    }
}

#[async_trait::async_trait]
impl<T> AsyncReadable for StdIoReader<T>
where
    T: AsyncRead + Unpin + Send + Sync,
{
    async fn read(&mut self, n: usize) -> Result<Vec<u8>> {
        let mut buf = vec![0u8; n];
        let size = self.inner.read(&mut buf).await?;
        if size == 0 {
            self.eof = true;
            buf.clear();
        } else {
            buf.truncate(size);
        }
        Ok(buf)
    }

    async fn readline(&mut self) -> Result<Vec<u8>> {
        let mut buf = Vec::new();
        let size = self.inner.read_until(b'\n', &mut buf).await?;
        if size == 0 {
            self.eof = true;
        }
        Ok(buf)
    }

    fn is_eof(&self) -> bool {
        self.eof
    }
}

struct StdIoWriter<T>
where
    T: AsyncWrite + Unpin + Send,
{
    inner: T,
}

impl<T> StdIoWriter<T>
where
    T: AsyncWrite + Unpin + Send,
{
    fn new(inner: T) -> Self {
        Self { inner }
    }
}

#[async_trait::async_trait]
impl<T> AsyncWritable for StdIoWriter<T>
where
    T: AsyncWrite + Unpin + Send + Sync,
{
    async fn write(&mut self, data: &[u8]) -> Result<()> {
        self.inner.write_all(data).await?;
        Ok(())
    }

    async fn flush(&mut self) -> Result<()> {
        self.inner.flush().await?;
        Ok(())
    }

    async fn close(&mut self) -> Result<()> {
        self.inner.shutdown().await?;
        Ok(())
    }
}

#[async_trait::async_trait]
impl Bros for LocalBros {
    fn name(&self) -> &str {
        "local"
    }

    fn normpath(&self, path: &StrOrBrosPath<'_>) -> BrosPath {
        let path = match path {
            StrOrBrosPath::Str(s) => PathBuf::from(s),
            StrOrBrosPath::BrosPath(p) => p.as_path().to_path_buf(),
        };
        BrosPath::from(normalize_path(&path))
    }

    fn home(&self) -> BrosPath {
        BrosPath::from(dirs::home_dir().unwrap_or_else(|| PathBuf::from(".")))
    }

    fn cwd(&self) -> BrosPath {
        BrosPath::from(self.cwd_path())
    }

    async fn chdir(&self, path: &BrosPath) -> Result<()> {
        let target = self.resolve(path);
        // Canonicalize first, then validate and store that same physical
        // path. Storing a lexically normalized path instead could differ
        // from what the kernel validated (`link/../sub` is `<link target>/..`
        // for the kernel, not the lexical parent). Like `getcwd(2)`, `cwd()`
        // is therefore symlink-free after a `chdir`.
        let canon = io_err(&target, fs::canonicalize(&target).await)?;
        // `metadata` follows symlinks (there are none left in `canon`).
        let meta = io_err(&canon, fs::metadata(&canon).await)?;
        if !meta.is_dir() {
            return Err(anyhow::Error::new(BrosError::NotADirectory {
                path: canon.to_string_lossy().to_string(),
            }));
        }
        *self.cwd.write().unwrap() = canon;
        Ok(())
    }

    async fn stat(&self, path: &BrosPath, follow_symlinks: bool) -> Result<StatResult> {
        let p = self.resolve(path);
        let metadata = if follow_symlinks {
            io_err(&p, fs::metadata(&p).await)?
        } else {
            io_err(&p, fs::symlink_metadata(&p).await)?
        };

        let st_size = metadata.len();

        #[cfg(unix)]
        let (st_mode, st_ino, st_dev, st_nlink, st_uid, st_gid, st_atime, st_mtime, st_ctime) = {
            let st_mode = metadata.mode();
            let st_ino = metadata.ino();
            let st_dev = metadata.dev();
            let st_nlink = metadata.nlink();
            let st_uid = metadata.uid();
            let st_gid = metadata.gid();
            let st_atime = metadata.atime() as f64 + (metadata.atime_nsec() as f64 / 1e9);
            let st_mtime = metadata.mtime() as f64 + (metadata.mtime_nsec() as f64 / 1e9);
            let st_ctime = metadata.ctime() as f64 + (metadata.ctime_nsec() as f64 / 1e9);
            (
                st_mode as u32,
                st_ino as u64,
                st_dev as u64,
                st_nlink as u64,
                st_uid as u32,
                st_gid as u32,
                st_atime,
                st_mtime,
                st_ctime,
            )
        };

        #[cfg(not(unix))]
        let (st_mode, st_ino, st_dev, st_nlink, st_uid, st_gid, st_atime, st_mtime, st_ctime) = {
            let st_mode = if metadata.is_dir() {
                0o040000 | 0o777
            } else if metadata.is_file() {
                0o100000 | 0o666
            } else {
                0
            };
            let st_atime = metadata
                .accessed()
                .ok()
                .map(system_time_to_f64)
                .unwrap_or(0.0);
            let st_mtime = metadata
                .modified()
                .ok()
                .map(system_time_to_f64)
                .unwrap_or(0.0);
            let st_ctime = metadata
                .created()
                .ok()
                .map(system_time_to_f64)
                .unwrap_or(st_mtime);
            (st_mode, 0, 0, 0, 0, 0, st_atime, st_mtime, st_ctime)
        };

        Ok(StatResult {
            st_mode,
            st_ino,
            st_dev,
            st_nlink,
            st_uid,
            st_gid,
            st_size,
            st_atime,
            st_mtime,
            st_ctime,
        })
    }

    async fn iterdir(&self, path: &BrosPath) -> Result<Vec<BrosPath>> {
        let p = self.resolve(path);
        let mut entries = Vec::new();
        let mut dir = io_err(&p, fs::read_dir(&p).await)?;
        while let Some(entry) = io_err(&p, dir.next_entry().await)? {
            entries.push(BrosPath::from(entry.path()));
        }
        Ok(entries)
    }

    async fn glob(
        &self,
        path: &BrosPath,
        pattern: &str,
        case_sensitive: bool,
    ) -> Result<Vec<BrosPath>> {
        let base = self.resolve(path);
        // An absolute pattern ignores the base (as `Path::join` does).
        // A relative one is searched under the base, which is escaped so
        // that `[`, `*`, `?` in a directory name are literal.
        let absolute_pattern = Path::new(pattern).is_absolute();
        let search = if absolute_pattern {
            pattern.to_string()
        } else {
            let base_str = base.to_str().ok_or_else(|| {
                anyhow::Error::new(BrosError::PathResolution {
                    path: base.to_string_lossy().to_string(),
                    source: anyhow!("base path is not valid UTF-8"),
                })
            })?;
            PathBuf::from(glob::Pattern::escape(base_str))
                .join(pattern)
                .to_string_lossy()
                .to_string()
        };
        let options = glob::MatchOptions {
            case_sensitive,
            require_literal_separator: true,
            require_literal_leading_dot: true,
        };

        let mut entries = Vec::new();
        for entry in glob::glob_with(&search, options).map_err(|err| {
            anyhow::Error::new(BrosError::PathResolution {
                path: search.clone(),
                source: anyhow!(err),
            })
        })? {
            let entry = entry.map_err(|err| {
                anyhow::Error::new(BrosError::PathResolution {
                    path: search.clone(),
                    source: anyhow!(err),
                })
            })?;
            // An escaped base containing glob metacharacters is matched as
            // a pattern component, hence case-insensitively when
            // `case_sensitive` is false; keep only results really under it.
            if !absolute_pattern && !entry.starts_with(&base) {
                continue;
            }
            entries.push(BrosPath::from(entry));
        }
        Ok(entries)
    }

    async fn read_bytes(&self, path: &BrosPath, limit: Option<usize>) -> Result<Vec<u8>> {
        let p = self.resolve(path);
        match limit {
            // No limit: read the whole file.
            None => Ok(io_err(&p, fs::read(&p).await)?),
            // Bounded: read at most `n` bytes through `take`. The buffer
            // grows as data arrives, so a huge `n` (even usize::MAX) never
            // reserves memory the file does not fill. The file is opened
            // even for n == 0, so a missing path or a directory is an error.
            Some(n) => {
                let file = io_err(&p, fs::File::open(&p).await)?;
                reject_directory(&p, &file).await?;
                let mut buf = Vec::with_capacity(n.min(READ_PREALLOC));
                io_err(&p, file.take(n as u64).read_to_end(&mut buf).await)?;
                Ok(buf)
            }
        }
    }

    /// Read at most `limit` bytes (default 100 MiB); a larger file is
    /// refused with `FileTooLarge`. The size reported by metadata is only a
    /// fast path (procfs and device files report 0): the read itself is
    /// bounded at `limit + 1` bytes. When the size was learnt by reading,
    /// `FileTooLarge::size` is a lower bound (`limit + 1`), not the real size.
    async fn read_bytes_safe(&self, path: &BrosPath, limit: Option<usize>) -> Result<Vec<u8>> {
        let max_size = limit.unwrap_or(DEFAULT_SAFE_READ_LIMIT);
        let p = self.resolve(path);
        let file = io_err(&p, fs::File::open(&p).await)?;
        let meta = io_err(&p, file.metadata().await)?;
        if meta.is_dir() {
            return Err(not_a_file(&p));
        }
        if meta.len() > max_size as u64 {
            return Err(anyhow::Error::new(BrosError::FileTooLarge {
                path: p.to_string_lossy().to_string(),
                size: meta.len(),
                limit: max_size,
            }));
        }
        let hint = usize::try_from(meta.len()).unwrap_or(usize::MAX);
        let mut buf = Vec::with_capacity(hint.min(max_size).min(READ_PREALLOC));
        let cap = u64::try_from(max_size.saturating_add(1)).unwrap_or(u64::MAX);
        io_err(&p, file.take(cap).read_to_end(&mut buf).await)?;
        if buf.len() > max_size {
            return Err(anyhow::Error::new(BrosError::FileTooLarge {
                path: p.to_string_lossy().to_string(),
                size: buf.len() as u64,
                limit: max_size,
            }));
        }
        Ok(buf)
    }

    async fn read_text(&self, path: &BrosPath) -> Result<String> {
        let p = self.resolve(path);
        Ok(io_err(&p, fs::read_to_string(&p).await)?)
    }

    async fn read_lines(&self, path: &BrosPath) -> Result<Vec<String>> {
        let p = self.resolve(path);
        let text = io_err(&p, fs::read_to_string(&p).await)?;
        let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
        Ok(normalized
            .split_inclusive('\n')
            .map(|s| s.to_string())
            .collect())
    }

    async fn read_lines_stream(&self, path: &BrosPath) -> Result<LineStream> {
        struct LineStreamState<R>
        where
            R: AsyncRead + Unpin + Send,
        {
            reader: BufReader<R>,
            buf: Vec<u8>,
            pending: VecDeque<String>,
            done: bool,
            path: String,
        }

        let p = self.resolve(path);
        let file = io_err(&p, fs::File::open(&p).await)?;
        let state = LineStreamState {
            reader: BufReader::new(file),
            buf: Vec::new(),
            pending: VecDeque::new(),
            done: false,
            // Owned copy: the unfold closure is 'static, so the borrowed
            // path cannot be captured.
            path: p.to_string_lossy().to_string(),
        };

        let stream = stream::unfold(state, |mut state| async move {
            loop {
                if let Some(line) = state.pending.pop_front() {
                    return Some((Ok(line), state));
                }
                if state.done {
                    return None;
                }

                state.buf.clear();
                match state.reader.read_until(b'\n', &mut state.buf).await {
                    Ok(0) => {
                        state.done = true;
                    }
                    Ok(_) => {
                        let text = String::from_utf8_lossy(&state.buf);
                        let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
                        let lines: Vec<String> = normalized
                            .split_inclusive('\n')
                            .map(str::to_string)
                            .collect();
                        if lines.is_empty() {
                            continue;
                        }
                        for line in lines {
                            state.pending.push_back(line);
                        }
                    }
                    Err(err) => {
                        // `io_err` maps io::Error -> BrosError and adds the
                        // path context. unwrap_err is safe: we hold an Err,
                        // so the mapping cannot succeed.
                        let mapped =
                            io_err(&state.path, Err(err) as std::io::Result<()>).unwrap_err();
                        return Some((Err(mapped), state));
                    }
                }
            }
        });

        Ok(Box::pin(stream))
    }

    async fn write_bytes(&self, path: &BrosPath, data: &[u8]) -> Result<usize> {
        let p = self.resolve(path);
        io_err(&p, fs::write(&p, data).await)?;
        Ok(data.len())
    }

    async fn write_text(&self, path: &BrosPath, data: &str, append: bool) -> Result<usize> {
        let p = self.resolve(path);
        if append {
            let mut file = io_err(
                &p,
                fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&p)
                    .await,
            )?;
            io_err(&p, file.write_all(data.as_bytes()).await)?;
        } else {
            io_err(&p, fs::write(&p, data).await)?;
        }
        Ok(data.len())
    }

    /// Write text to file atomically using a temporary file
    async fn write_atomic_text(&self, path: &BrosPath, data: &str) -> Result<usize> {
        let p = self.resolve(path);
        write_atomic_impl(&p, data.as_bytes()).await
    }

    /// Write bytes to file atomically using a temporary file
    async fn write_atomic_bytes(&self, path: &BrosPath, data: &[u8]) -> Result<usize> {
        let p = self.resolve(path);
        write_atomic_impl(&p, data).await
    }

    async fn mkdir(&self, path: &BrosPath, parents: bool, exist_ok: bool) -> Result<()> {
        let p = self.resolve(path);
        let create = if parents {
            fs::create_dir_all(&p).await
        } else {
            fs::create_dir(&p).await
        };
        match create {
            Ok(()) => Ok(()),
            // Only a pre-existing *directory* is masked by `exist_ok`; any other
            // failure (missing parent, permissions, ...) still surfaces.
            // `metadata` follows symlinks: a symlink to a directory counts, a
            // file (or a dangling link) does not.
            Err(err) if exist_ok && err.kind() == ErrorKind::AlreadyExists => {
                match fs::metadata(&p).await {
                    Ok(meta) if meta.is_dir() => Ok(()),
                    _ => io_err(&p, Err(err)),
                }
            }
            Err(err) => io_err(&p, Err(err)),
        }
    }

    async fn remove(&self, path: &BrosPath, recursive: bool) -> Result<()> {
        let target = self.resolve(path);
        // Symlink-aware dispatch: `symlink_metadata` inspects the link
        // itself, so a dangling symlink is removed as a link, not followed.
        let meta = io_err(&target, fs::symlink_metadata(&target).await)?;
        if meta.file_type().is_symlink() {
            io_err(&target, fs::remove_file(&target).await)?;
        } else if meta.is_dir() {
            if recursive {
                io_err(&target, fs::remove_dir_all(&target).await)?;
            } else {
                // `remove_dir` (not `remove_dir_all`) so a non-empty
                // directory surfaces a real error instead of being
                // silently wiped.
                io_err(&target, fs::remove_dir(&target).await)?;
            }
        } else {
            io_err(&target, fs::remove_file(&target).await)?;
        }
        Ok(())
    }

    async fn rename(&self, from: &BrosPath, to: &BrosPath) -> Result<()> {
        let from = self.resolve(from);
        let to = self.resolve(to);
        io_err(&from, fs::rename(&from, &to).await)?;
        Ok(())
    }

    async fn exec(&self, args: &[String]) -> Result<Box<dyn BrosProcess>> {
        if args.is_empty() {
            return Err(anyhow!("missing command"));
        }
        // A relative program containing a separator is resolved against the
        // instance CWD, not left to the platform (std documents that as
        // unspecified when `current_dir` is set). The child's argv[0] is then
        // the absolute path. A bare name uses PATH; relative PATH entries are
        // not defined by this crate.
        let program = if args[0].contains('/') && Path::new(&args[0]).is_relative() {
            self.cwd_path().join(&args[0])
        } else {
            PathBuf::from(&args[0])
        };
        let mut command = Command::new(program);
        if args.len() > 1 {
            command.args(&args[1..]);
        }
        // Children inherit the instance CWD, so `exec` sees the same
        // directory the rest of this instance sees.
        command.current_dir(self.cwd_path());
        command.stdin(std::process::Stdio::piped());
        command.stdout(std::process::Stdio::piped());
        command.stderr(std::process::Stdio::piped());
        let command_str = args.join(" ");
        let mut child = command
            .spawn()
            .map_err(|e| crate::error::exec_io_err(&command_str, e))?;
        let stdin = child.stdin.take().ok_or_else(|| {
            anyhow::Error::new(BrosError::Exec {
                command: command_str.clone(),
                source: anyhow!("missing stdin"),
            })
        })?;
        let stdout = child.stdout.take().ok_or_else(|| {
            anyhow::Error::new(BrosError::Exec {
                command: command_str.clone(),
                source: anyhow!("missing stdout"),
            })
        })?;
        let stderr = child.stderr.take().ok_or_else(|| {
            anyhow::Error::new(BrosError::Exec {
                command: command_str,
                source: anyhow!("missing stderr"),
            })
        })?;
        Ok(Box::new(LocalProcess {
            child,
            stdin: StdIoWriter::new(stdin),
            stdout: Some(StdIoReader::new(stdout)),
            stderr: Some(StdIoReader::new(stderr)),
            null_stdout: StdIoReader::new(tokio::io::empty()),
            null_stderr: StdIoReader::new(tokio::io::empty()),
            exit_status: None,
        }))
    }

    /// Batch write multiple files sequentially. **Not atomic as a group** —
    /// each file is written with plain `write_text` (no temp-file + rename),
    /// and a failure on one file leaves the earlier ones written. Per-file
    /// results are returned so callers can see exactly which failed.
    /// For all-or-nothing semantics, call `write_atomic_text` yourself and
    /// clean up on the first error.
    async fn batch_write(&self, files: &[(&BrosPath, &str)]) -> Result<Vec<Result<usize>>> {
        let mut results = Vec::with_capacity(files.len());
        for (path, content) in files {
            results.push(self.write_text(path, content, false).await);
        }
        Ok(results)
    }

    /// Batch read text from multiple files
    async fn batch_read_text(&self, paths: &[&BrosPath]) -> Result<Vec<Result<String>>> {
        let mut results = Vec::with_capacity(paths.len());
        for path in paths {
            results.push(self.read_text(path).await);
        }
        Ok(results)
    }
}

fn normalize_path(path: &Path) -> PathBuf {
    use std::ffi::OsString;
    use std::path::Component;

    let mut parts: Vec<OsString> = Vec::new();
    let mut prefix: Option<OsString> = None;
    let mut has_root = false;

    for component in path.components() {
        match component {
            Component::Prefix(prefix_comp) => {
                prefix = Some(prefix_comp.as_os_str().to_os_string());
            }
            Component::RootDir => {
                has_root = true;
            }
            Component::CurDir => {}
            Component::ParentDir => {
                if let Some(last) = parts.last() {
                    if last != ".." {
                        parts.pop();
                    } else if !has_root {
                        parts.push(OsString::from(".."));
                    }
                } else if !has_root {
                    parts.push(OsString::from(".."));
                }
            }
            Component::Normal(part) => parts.push(part.to_os_string()),
        }
    }

    let mut out = PathBuf::new();
    if let Some(prefix) = prefix {
        out.push(prefix);
    }
    if has_root {
        out.push(std::path::MAIN_SEPARATOR.to_string());
    }
    for part in parts {
        out.push(part);
    }
    if out.as_os_str().is_empty() {
        out.push(".");
    }
    out
}

#[cfg(not(unix))]
fn system_time_to_f64(time: SystemTime) -> f64 {
    time.duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs_f64())
        .unwrap_or(0.0)
}
/// Monotonic counter to keep temp names unique within a process.
static ATOMIC_WRITE_SEQ: AtomicU64 = AtomicU64::new(0);
/// How many temp names are tried before giving up.
const ATOMIC_TEMP_TRIES: usize = 64;
/// Upper bound for up-front buffer reservation when reading.
const READ_PREALLOC: usize = 64 * 1024;

fn not_a_file(path: &Path) -> anyhow::Error {
    io_err(
        path,
        Err::<(), _>(std::io::Error::from(ErrorKind::IsADirectory)),
    )
    .unwrap_err()
}

async fn reject_directory(path: &Path, file: &fs::File) -> Result<()> {
    if io_err(path, file.metadata().await)?.is_dir() {
        return Err(not_a_file(path));
    }
    Ok(())
}

/// Replace `path` with `data` atomically: write a temp file next to it,
/// fsync it, rename it over the destination, fsync the directory.
///
/// - A symlink destination is written *through* (the link stays, the file it
///   points at is replaced); a dangling link is an error.
/// - A destination that exists but is not a regular file is refused.
/// - An existing file keeps its permission bits (`mode & 0o777`, never
///   wider): the temp is created with that mode and set exactly with
///   `fchmod` on the handle before any data is written. A new file gets the
///   normal create mode (0o666 & !umask).
/// - **Nothing else is preserved**: owner and group, ACLs, xattrs, hard
///   links (the destination becomes a new inode) and setuid/setgid/sticky
///   bits are not carried over.
/// - The temp is opened with `create_new`; on a name collision the next
///   sequence number is tried (bounded), and a file we did not create is
///   never removed.
/// - The parent directory is fsynced after the rename on unix, best effort:
///   the destination already holds the new data, so a failure there (such as
///   a directory that can't be opened for reading) is not reported. Not done
///   on other platforms.
async fn write_atomic_impl(path: &Path, data: &[u8]) -> Result<usize> {
    let target = match fs::symlink_metadata(path).await {
        Ok(meta) if meta.file_type().is_symlink() => io_err(path, fs::canonicalize(path).await)?,
        Ok(_) => path.to_path_buf(),
        Err(err) if err.kind() == ErrorKind::NotFound => path.to_path_buf(),
        Err(err) => return io_err(path, Err(err)),
    };
    let existing_mode: Option<u32> = match fs::metadata(&target).await {
        Ok(meta) if meta.is_file() => Some(file_permission_bits(&meta)),
        Ok(_) => return Err(not_a_file(&target)),
        Err(err) if err.kind() == ErrorKind::NotFound => None,
        Err(err) => return io_err(&target, Err(err)),
    };
    let file_name = target
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .ok_or_else(|| anyhow!("path has no file name: {}", path.display()))?;

    let mut created = None;
    for _ in 0..ATOMIC_TEMP_TRIES {
        let seq = ATOMIC_WRITE_SEQ.fetch_add(1, Ordering::Relaxed);
        let temp = target.with_file_name(format!(
            ".{}.bros-{:?}-{}.tmp",
            file_name,
            std::process::id(),
            seq
        ));
        let mut opts = fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        if let Some(mode) = existing_mode {
            opts.mode(mode);
        }
        match opts.open(&temp).await {
            Ok(file) => {
                created = Some((file, temp));
                break;
            }
            Err(err) if err.kind() == ErrorKind::AlreadyExists => continue,
            Err(err) => return io_err(&temp, Err(err)),
        }
    }
    let Some((mut file, temp)) = created else {
        return io_err(
            &target,
            Err(std::io::Error::new(
                ErrorKind::AlreadyExists,
                "no free temp file name",
            )),
        );
    };

    // Only a temp file we created above is ever removed.
    let result: Result<()> = async {
        #[cfg(unix)]
        if let Some(mode) = existing_mode {
            // Exact mode before any data lands in the file (the create
            // mode alone is reduced by the umask).
            io_err(
                &temp,
                file.set_permissions(std::fs::Permissions::from_mode(mode))
                    .await,
            )?;
        }
        io_err(&temp, file.write_all(data).await)?;
        io_err(&temp, file.sync_all().await)?;
        drop(file);
        io_err(&target, fs::rename(&temp, &target).await)?;
        Ok(())
    }
    .await;
    if result.is_err() {
        let _ = fs::remove_file(&temp).await;
    }
    result?;

    #[cfg(unix)]
    {
        let parent = target
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        // An error here would read as "not written" although it was.
        if let Ok(dir) = fs::File::open(parent).await {
            let _ = dir.sync_all().await;
        }
    }
    Ok(data.len())
}

#[cfg(unix)]
fn file_permission_bits(meta: &std::fs::Metadata) -> u32 {
    meta.mode() & 0o777
}

#[cfg(not(unix))]
fn file_permission_bits(_meta: &std::fs::Metadata) -> u32 {
    0
}
