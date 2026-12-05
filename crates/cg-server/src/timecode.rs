//! The timecode « at timecode » takes follow: the server's time of day,
//! kept on the house clock by the Core (PTP or NTP). The schedule fires its
//! « at timecode » entries on it (see [`crate::schedule`]) and the
//! Operator's chip shows it.

use serde::Serialize;

/// What the Settings and the Operator show of the timecode in use.
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TimecodeState {
    /// The input chosen ("" = the server's clock).
    pub input: String,
    /// Its timecode is coming in.
    pub ok: bool,
    /// Source − server time of day, ms (0 with the server's clock).
    pub offset_ms: i64,
    pub error: Option<String>,
}
