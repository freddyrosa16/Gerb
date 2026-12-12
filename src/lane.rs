//! A model working on one side of a talk, or giving a second opinion.

use crate::cli;

/// The model and how it was picked.
#[derive(Clone, Debug)]
pub struct Lane {
    /// As `Picker::chosen` gives it.
    pub model: Option<String>,
    pub choice: cli::Choice,
    pub name: String,
    pub logo: String,
}
