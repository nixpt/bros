use std::ffi::OsStr;
use std::fmt;
use std::path::{Component, Path, PathBuf};

use anyhow::{Result, anyhow};

use crate::{
    LineStream, StatResult, StrOrBrosPath, get_current_bros, normalize_path_arg, normpath,
};

#[derive(Clone, Eq, PartialEq, Hash)]
pub struct BrosPath {
    path: PathBuf,
}

impl BrosPath {
    pub fn new<P: Into<PathBuf>>(path: P) -> Self {
        Self { path: path.into() }
    }

    pub fn from(path: PathBuf) -> Self {
        Self { path }
    }

    pub fn unsafe_from_local_path(path: &Path) -> Self {
        Self::from(path.to_path_buf())
    }

    pub fn unsafe_to_local_path(&self) -> PathBuf {
        self.path.clone()
    }

    pub fn as_path(&self) -> &Path {
        &self.path
    }

    pub fn name(&self) -> String {
        self.path
            .file_name()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default()
    }

    pub fn parent(&self) -> BrosPath {
        if let Some(parent) = self.path.parent() {
            return BrosPath::from(parent.to_path_buf());
        }
        if self.is_absolute() {
            return self.clone();
        }
        BrosPath::from(PathBuf::from("."))
    }

    pub fn is_absolute(&self) -> bool {
        self.path.is_absolute()
    }

    pub fn joinpath(&self, other: &str) -> Self {
        Self::from(self.path.join(other))
    }

    pub fn canonical(&self) -> BrosPath {
        let abs = if self.is_absolute() {
            self.clone()
        } else {
            let cwd = get_current_bros().cwd();
            BrosPath::from(cwd.as_path().join(&self.path))
        };
        normpath(&StrOrBrosPath::BrosPath(&abs))
    }

    pub fn relative_to(&self, other: &BrosPath) -> Result<BrosPath> {
        let relative = self
            .path
            .strip_prefix(&other.path)
            .map_err(|err| anyhow!(err))?;
        Ok(BrosPath::from(relative.to_path_buf()))
    }

    pub fn home() -> BrosPath {
        get_current_bros().home()
    }

    pub fn cwd() -> BrosPath {
        get_current_bros().cwd()
    }

    pub fn expanduser(&self) -> BrosPath {
        let mut components = self.path.components();
        match components.next() {
            Some(Component::Normal(part)) if part == OsStr::new("~") => {
                let mut expanded = BrosPath::home().path;
                for comp in components {
                    expanded.push(comp.as_os_str());
                }
                BrosPath::from(expanded)
            }
            _ => self.clone(),
        }
    }

    pub async fn stat(&self, follow_symlinks: bool) -> Result<StatResult> {
        get_current_bros().stat(self, follow_symlinks).await
    }

    pub async fn exists(&self, follow_symlinks: bool) -> bool {
        self.stat(follow_symlinks).await.is_ok()
    }

    pub async fn is_file(&self, follow_symlinks: bool) -> bool {
        match self.stat(follow_symlinks).await {
            Ok(stat) => mode_is_file(stat.st_mode),
            Err(_) => false,
        }
    }

    pub async fn is_dir(&self, follow_symlinks: bool) -> bool {
        match self.stat(follow_symlinks).await {
            Ok(stat) => mode_is_dir(stat.st_mode),
            Err(_) => false,
        }
    }

    pub async fn iterdir(&self) -> Result<Vec<BrosPath>> {
        get_current_bros().iterdir(self).await
    }

    pub async fn glob(&self, pattern: &str, case_sensitive: bool) -> Result<Vec<BrosPath>> {
        get_current_bros().glob(self, pattern, case_sensitive).await
    }

    pub async fn read_bytes(&self, limit: Option<usize>) -> Result<Vec<u8>> {
        get_current_bros().read_bytes(self, limit).await
    }

    pub async fn read_text(&self) -> Result<String> {
        get_current_bros().read_text(self).await
    }

    pub async fn read_lines(&self) -> Result<Vec<String>> {
        get_current_bros().read_lines(self).await
    }

    pub async fn read_lines_stream(&self) -> Result<LineStream> {
        get_current_bros().read_lines_stream(self).await
    }

    pub async fn write_bytes(&self, data: &[u8]) -> Result<usize> {
        get_current_bros().write_bytes(self, data).await
    }

    pub async fn write_text(&self, data: &str) -> Result<usize> {
        get_current_bros().write_text(self, data, false).await
    }

    pub async fn append_text(&self, data: &str) -> Result<usize> {
        get_current_bros().write_text(self, data, true).await
    }

    pub async fn mkdir(&self, parents: bool, exist_ok: bool) -> Result<()> {
        get_current_bros().mkdir(self, parents, exist_ok).await
    }

    pub fn to_string_lossy(&self) -> String {
        self.path.to_string_lossy().to_string()
    }

    // Async stream utilities
    pub async fn read_lines_vec(&self) -> Result<Vec<String>> {
        self.read_lines().await
    }

    pub async fn read_lines_to_string(&self) -> Result<String> {
        let lines = self.read_lines().await?;
        // `read_lines` uses `split_inclusive('\n')`, so each element already
        // carries its trailing newline — concatenating without a separator
        // reconstructs the original bytes instead of doubling the newlines.
        Ok(lines.concat())
    }

    pub async fn read_lines_filter<F>(&self, predicate: F) -> Result<Vec<String>>
    where
        F: Fn(&str) -> bool,
    {
        let lines = self.read_lines().await?;
        Ok(lines.into_iter().filter(|line| predicate(line)).collect())
    }

    pub async fn read_lines_map<F, R>(&self, mapper: F) -> Result<Vec<R>>
    where
        F: Fn(&str) -> Option<R>,
    {
        let lines = self.read_lines().await?;
        Ok(lines.into_iter().filter_map(|line| mapper(&line)).collect())
    }

    // Pattern matching
    /// Pure in-memory glob match: does this path match the pattern?
    ///
    /// No filesystem access — works for nonexistent paths. The whole path
    /// is matched: `*` matches any sequence of characters (in this crate's
    /// `matches_path` it *does* cross path separators), `?` exactly one,
    /// `[abc]` a character class. Invalid patterns are an error.
    pub async fn matches_pattern(&self, pattern: &str) -> Result<bool> {
        let pat = glob::Pattern::new(pattern)
            .map_err(|e| anyhow::anyhow!("Invalid glob pattern: {}", e))?;
        Ok(pat.matches_path(self.as_path()))
    }

    pub async fn matches_glob(&self, pattern: &str) -> Result<bool> {
        self.matches_pattern(pattern).await
    }
}

impl fmt::Debug for BrosPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "BrosPath({:?})", self.path)
    }
}

impl fmt::Display for BrosPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.path.to_string_lossy())
    }
}

impl From<&str> for BrosPath {
    fn from(value: &str) -> Self {
        BrosPath::new(PathBuf::from(value))
    }
}

impl From<PathBuf> for BrosPath {
    fn from(value: PathBuf) -> Self {
        BrosPath::new(value)
    }
}

impl From<&Path> for BrosPath {
    fn from(value: &Path) -> Self {
        BrosPath::new(value.to_path_buf())
    }
}

impl AsRef<Path> for BrosPath {
    fn as_ref(&self) -> &Path {
        &self.path
    }
}

impl std::ops::Div<&str> for BrosPath {
    type Output = BrosPath;

    fn div(self, rhs: &str) -> Self::Output {
        self.joinpath(rhs)
    }
}

impl std::ops::Div<&BrosPath> for BrosPath {
    type Output = BrosPath;

    fn div(self, rhs: &BrosPath) -> Self::Output {
        self.joinpath(&rhs.to_string_lossy())
    }
}

pub fn normalize_path(arg: &crate::StrOrBrosPath<'_>) -> BrosPath {
    normalize_path_arg(arg)
}

fn mode_is_dir(mode: u32) -> bool {
    (mode & 0o170000) == 0o040000
}

fn mode_is_file(mode: u32) -> bool {
    (mode & 0o170000) == 0o100000
}
