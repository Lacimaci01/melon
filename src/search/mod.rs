//! Search engine selection and address bar resolution.

pub mod engines;
pub mod resolver;
mod tlds;

pub use engines::{SearchEngine, SearchEngines};
pub use resolver::{InternalPage, Resolution, resolve};
