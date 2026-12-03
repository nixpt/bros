use std::path::Path;

use anyhow::Error;

/// Specific error types for bros operations
#[derive(Debug, thiserror::Error)]
pub enum BrosError {
    #[error("File not found: {path}")]
    NotFound { path: String },
    #[error("Permission denied: {path}")]
    PermissionDenied { path: String },
    #[error("Path is not a directory: {path}")]
    NotADirectory { path: String },
    #[error("Path is not a file: {path}")]
    NotAFile { path: String },
    #[error("Cannot create directory: {path}")]
    CreateDirectory { path: String, source: Error },
    #[error("Cannot execute process: {command}")]
    Exec { command: String, source: Error },
    #[error("Cannot write file: {path}")]
    Write { path: String, source: Error },
    #[error("Path resolution failed: {path}")]
    PathResolution { path: String, source: Error },
    /// An I/O failure with no more specific variant (for example
    /// `AlreadyExists`). The underlying `std::io::Error` is in the anyhow chain.
    #[error("I/O error: {path}")]
    Io { path: String },
    /// The backend does not implement this operation (a default trait
    /// method was called). Never degrades to a weaker behaviour silently.
    #[error("{operation}: not supported by this backend")]
    Unsupported { operation: String },
    #[error("File too large: {path} ({size} bytes) exceeds limit of {limit} bytes")]
    FileTooLarge {
        path: String,
        size: u64,
        limit: usize,
    },
}

impl BrosError {
    /// Map an `io::Error` kind to the matching variant, carrying `path`.
    /// Kinds without a dedicated variant become [`BrosError::Io`].
    pub fn from_io(path: &Path, err: &std::io::Error) -> Self {
        let path = path.to_string_lossy().to_string();
        match err.kind() {
            std::io::ErrorKind::NotFound => Self::NotFound { path },
            std::io::ErrorKind::PermissionDenied => Self::PermissionDenied { path },
            std::io::ErrorKind::IsADirectory => Self::NotAFile { path },
            std::io::ErrorKind::NotADirectory => Self::NotADirectory { path },
            _ => Self::Io { path },
        }
    }
}

/// Helper to convert a path and error to a NotFound error
pub fn path_not_found<P: AsRef<Path>>(path: P) -> BrosError {
    BrosError::NotFound {
        path: path.as_ref().to_string_lossy().to_string(),
    }
}

/// Helper to convert a path and error to a PermissionDenied error
pub fn path_permission_denied<P: AsRef<Path>>(path: P) -> BrosError {
    BrosError::PermissionDenied {
        path: path.as_ref().to_string_lossy().to_string(),
    }
}

/// Helper to convert a path and error to a NotADirectory error
pub fn path_not_a_directory<P: AsRef<Path>>(path: P) -> BrosError {
    BrosError::NotADirectory {
        path: path.as_ref().to_string_lossy().to_string(),
    }
}

/// Helper to convert a path and error to a NotAFile error
pub fn path_not_a_file<P: AsRef<Path>>(path: P) -> BrosError {
    BrosError::NotAFile {
        path: path.as_ref().to_string_lossy().to_string(),
    }
}

/// Helper to convert a path and error to a CreateDirectory error
pub fn path_create_directory<P: AsRef<Path>>(path: P, source: anyhow::Error) -> BrosError {
    BrosError::CreateDirectory {
        path: path.as_ref().to_string_lossy().to_string(),
        source,
    }
}

/// Map an io::Result through BrosError with the real path attached.
///
/// The returned `anyhow::Error` is the original `io::Error` with the
/// structured [`BrosError`] as its context, so callers can downcast to
/// **either** `BrosError` or `std::io::Error`, and `Display` names the path.
///
/// ```ignore
/// io_err(path, fs::read(path).await)?;
/// ```
pub fn io_err<T, P: AsRef<Path> + ?Sized>(
    path: &P,
    result: std::io::Result<T>,
) -> anyhow::Result<T> {
    result.map_err(|e| {
        let mapped = BrosError::from_io(path.as_ref(), &e);
        anyhow::Error::new(e).context(mapped)
    })
}

/// Build the error for a failed process spawn: `BrosError::Exec` as context
/// over the original `io::Error` (downcastable). The variant's own `source`
/// field holds an equivalent copy (same kind / OS error) because `io::Error`
/// is not `Clone`.
pub fn exec_io_err(command: &str, err: std::io::Error) -> anyhow::Error {
    let copy = match err.raw_os_error() {
        Some(code) => std::io::Error::from_raw_os_error(code),
        None => std::io::Error::new(err.kind(), err.to_string()),
    };
    anyhow::Error::new(err).context(BrosError::Exec {
        command: command.to_string(),
        source: anyhow::Error::new(copy),
    })
}

/// Helper to convert a command and error to an Exec error
pub fn command_exec_failed(command: &str, source: anyhow::Error) -> BrosError {
    BrosError::Exec {
        command: command.to_string(),
        source,
    }
}

/// Helper to convert a path and error to a PathResolution error
pub fn path_resolution_error<P: AsRef<Path>>(path: P, source: anyhow::Error) -> BrosError {
    BrosError::PathResolution {
        path: path.as_ref().to_string_lossy().to_string(),
        source,
    }
}

/// Helper to convert a path, size and limit to a FileTooLarge error
pub fn file_too_large<P: AsRef<Path>>(path: P, size: u64, limit: usize) -> BrosError {
    BrosError::FileTooLarge {
        path: path.as_ref().to_string_lossy().to_string(),
        size,
        limit,
    }
}
