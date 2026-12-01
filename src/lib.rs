//! Astra Programming Language
//!
//! Astra is an LLM/Agent-native programming language designed for verifiability
//! and deterministic feedback.

#![allow(clippy::result_large_err)]

pub mod cache;
pub mod cli;
pub mod diagnostics;
pub mod effects;
pub mod formatter;
pub mod interpreter;
pub mod lsp;
pub mod manifest;
pub mod parser;
pub mod stdlib;
pub mod testing;
pub mod typechecker;

/// Re-export commonly used types
pub mod prelude {
    pub use crate::diagnostics::{Diagnostic, Severity, Span};
    pub use crate::parser::ast::*;
}
