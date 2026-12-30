//! HTML report generation module.
//!
//! This module generates interactive HTML reports matching the Go version exactly.

pub mod generation;
mod render;
mod serve;
mod types;

pub use render::Renderer;
pub use serve::serve;
pub use types::*;
