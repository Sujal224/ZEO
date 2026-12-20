//! Backend analytics application services and engine re-exports.

mod query_service;
mod spreadsheet;

pub use zeo_engine::analytics::*;

pub(crate) use query_service::{
    discover_workbook_relationships, execute_plan, execute_workbook_plan,
};
pub(crate) use spreadsheet::answer;
