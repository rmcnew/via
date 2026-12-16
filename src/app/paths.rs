//! vied's directories (design §18).
//!
//! The XDG base directories are resolved from an injected environment lookup, not from the
//! process environment directly, so that tests never need `std::env::set_var` (which is
//! `unsafe` in edition 2024). The same XDG rules apply on Linux and macOS.

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};

/// Reads environment variables.
pub trait EnvLookup: Send + Sync {
    /// Returns the value of `name`, if set.
    fn var_os(&self, name: &str) -> Option<OsString>;
}

/// The process environment.
#[derive(Debug, Clone, Copy, Default)]
pub struct ProcessEnv;

impl EnvLookup for ProcessEnv {
    fn var_os(&self, name: &str) -> Option<OsString> {
        std::env::var_os(name)
    }
}

impl<F> EnvLookup for F
where
    F: Fn(&str) -> Option<OsString> + Send + Sync,
{
    fn var_os(&self, name: &str) -> Option<OsString> {
        self(name)
    }
}

/// An error in finding vied's directories.
#[derive(Debug, thiserror::Error)]
pub enum PathsError {
    /// `HOME` is not set to an absolute path.
    #[error(
        "HOME is not set to an absolute path, so vied cannot find its configuration and state directories"
    )]
    NoHome,
    /// A directory could not be created.
    #[error("could not create directory {path}: {source}")]
    Create {
        /// The directory.
        path: PathBuf,
        /// The cause.
        #[source]
        source: io::Error,
    },
}

/// vied's directories.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dirs {
    /// `$XDG_CONFIG_HOME/vied`.
    pub config: PathBuf,
    /// `$XDG_STATE_HOME/vied`.
    pub state: PathBuf,
    /// `$XDG_CACHE_HOME/vied`.
    pub cache: PathBuf,
    /// `$XDG_RUNTIME_DIR/vied`, if the system has a runtime directory (macOS does not).
    pub runtime: Option<PathBuf>,
}

impl Dirs {
    /// The user configuration file.
    #[must_use]
    pub fn config_file(&self) -> PathBuf {
        self.config.join("config.toml")
    }

    /// Where log files go.
    #[must_use]
    pub fn log_dir(&self) -> PathBuf {
        self.state.join("log")
    }

    /// Where crash reports go.
    #[must_use]
    pub fn crash_dir(&self) -> PathBuf {
        self.state.join("crash")
    }
}

/// An absolute path from a variable; the XDG specification says relative values are ignored.
fn absolute_var(env: &dyn EnvLookup, name: &str) -> Option<PathBuf> {
    env.var_os(name)
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
}

/// Resolves vied's directories.
///
/// # Errors
///
/// Returns [`PathsError::NoHome`] if `HOME` is missing or relative.
///
/// # Examples
///
/// ```
/// # fn main() -> Result<(), Box<dyn std::error::Error>> {
/// use std::ffi::OsString;
/// use vied::app::paths::resolve;
///
/// let env = |name: &str| (name == "HOME").then(|| OsString::from("/home/alice"));
/// let dirs = resolve(&env)?;
/// assert_eq!(dirs.state.to_str(), Some("/home/alice/.local/state/vied"));
/// assert_eq!(dirs.runtime, None);
/// # Ok(())
/// # }
/// ```
pub fn resolve(env: &dyn EnvLookup) -> Result<Dirs, PathsError> {
    let home = absolute_var(env, "HOME").ok_or(PathsError::NoHome)?;
    let base =
        |var: &str, default: &str| absolute_var(env, var).unwrap_or_else(|| home.join(default));
    Ok(Dirs {
        config: base("XDG_CONFIG_HOME", ".config").join("vied"),
        state: base("XDG_STATE_HOME", ".local/state").join("vied"),
        cache: base("XDG_CACHE_HOME", ".cache").join("vied"),
        runtime: absolute_var(env, "XDG_RUNTIME_DIR").map(|d| d.join("vied")),
    })
}

/// Creates a directory (and its parents) that only the user can enter: mode 0700.
///
/// # Errors
///
/// Returns [`PathsError::Create`] if the directory cannot be created or its mode set.
pub async fn ensure_private_dir(path: &Path) -> Result<(), PathsError> {
    use std::os::unix::fs::PermissionsExt;
    let err = |source| PathsError::Create {
        path: path.to_path_buf(),
        source,
    };
    tokio::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
        .await
        .map_err(err)?;
    tokio::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))
        .await
        .map_err(err)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xdg_variables_override_the_defaults_when_absolute() -> Result<(), PathsError> {
        let env = |name: &str| match name {
            "HOME" => Some(OsString::from("/h")),
            "XDG_CONFIG_HOME" => Some(OsString::from("/cfg")),
            "XDG_STATE_HOME" => Some(OsString::from("relative/state")),
            "XDG_RUNTIME_DIR" => Some(OsString::from("/run/user/1000")),
            _ => None,
        };
        let dirs = resolve(&env)?;
        assert_eq!(dirs.config, PathBuf::from("/cfg/vied"));
        assert_eq!(dirs.state, PathBuf::from("/h/.local/state/vied"));
        assert_eq!(dirs.cache, PathBuf::from("/h/.cache/vied"));
        assert_eq!(dirs.runtime, Some(PathBuf::from("/run/user/1000/vied")));
        assert_eq!(dirs.config_file(), PathBuf::from("/cfg/vied/config.toml"));
        Ok(())
    }

    #[test]
    fn a_missing_or_relative_home_is_an_error() {
        let none = |_: &str| None;
        assert!(matches!(resolve(&none), Err(PathsError::NoHome)));
        let relative = |name: &str| (name == "HOME").then(|| OsString::from("home"));
        assert!(matches!(resolve(&relative), Err(PathsError::NoHome)));
    }

    #[tokio::test]
    async fn private_directories_have_mode_0700() -> Result<(), Box<dyn std::error::Error>> {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir()?;
        let dir = tmp.path().join("a/b");
        ensure_private_dir(&dir).await?;
        assert_eq!(std::fs::metadata(&dir)?.permissions().mode() & 0o777, 0o700);
        Ok(())
    }
}
