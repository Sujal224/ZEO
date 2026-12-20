//! Backend analytics application services and engine re-exports.

mod query_service;
mod spreadsheet;

pub use zeo_engine::analytics::*;

pub(crate) use query_service::execute_plan;
pub(crate) use spreadsheet::answer;
