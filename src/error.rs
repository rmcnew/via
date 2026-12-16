//! The crate-level error type (AGENTS §6.1).
//!
//! Each module defines its own error enum; [`Error`] joins them with `#[from]` conversions, so
//! that `?` works across module boundaries while each error keeps its structure and source.

/// Any error from vied.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// Starting the application failed.
    #[error(transparent)]
    App(#[from] crate::app::AppError),
    /// An environment operation failed.
    #[error(transparent)]
    Env(#[from] crate::env::EnvError),
    /// Loading a file failed.
    #[error(transparent)]
    Load(#[from] crate::files::LoadError),
    /// The configuration is invalid.
    #[error(transparent)]
    Config(#[from] crate::config::ConfigError),
    /// A text coordinate is out of range.
    #[error(transparent)]
    Text(#[from] crate::core::text::TextError),
    /// An option name or value is invalid.
    #[error(transparent)]
    Option(#[from] crate::core::options::OptionError),
    /// An ex command failed.
    #[error(transparent)]
    Ex(#[from] crate::core::ex::ExError),
    /// Key notation is invalid.
    #[error(transparent)]
    KeyNotation(#[from] crate::core::keymap::KeyNotationError),
    /// A path is invalid.
    #[error(transparent)]
    Path(#[from] crate::core::location::PathError),
}
