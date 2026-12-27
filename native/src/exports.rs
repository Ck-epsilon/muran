//! Local-only export result shared by offline keepsakes such as postcards.

use std::path::PathBuf;

pub enum ExportOutcome {
    Saved(PathBuf),
    Cancelled,
}
