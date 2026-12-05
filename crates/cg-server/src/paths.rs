//! Where the plugin keeps its data.

use std::path::PathBuf;

/// The data directory when the Core gives none (`STRATA_APP_DATA`): `data`
/// beside the working directory, for a run by hand.
pub fn user_data_dir() -> PathBuf {
    PathBuf::from("data")
}
