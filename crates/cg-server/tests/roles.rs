//! End-to-end tests of the server as its users: the real `strata-graphics`
//! binary on a fresh data folder, driven over HTTP by browsers relayed by
//! Strata Core for an admin, a designer, an operator and a viewer (the
//! Core's identity headers), and by API keys.
//!
//! - `matrix`: every write route (and the admin-only reads) against every
//!   role: allowed → 2xx, refused → 403.
//! - `admin`, `designer`, `operator`, `viewer`: what each role does in a
//!   day of work, and that the result shows (a GET after the change).
//! - `stations`: preparing and driving a channel, one station at a time.
//! - `rights`: each right alone opens its gestures; every other right
//!   without it does not.
//! - `identity`: who the Core says comes in, their rights,
//!   `/strata/access`, cross-site requests.
//!
//! A check that fails because the server does something it should not is
//! kept, asserting the right behavior, and marked `#[ignore = "BUG: …"]`.

mod common;

#[path = "roles/admin.rs"]
mod admin;
#[path = "roles/designer.rs"]
mod designer;
#[path = "roles/identity.rs"]
mod identity;
#[path = "roles/matrix.rs"]
mod matrix;
#[path = "roles/operator.rs"]
mod operator;
#[path = "roles/rights.rs"]
mod rights;
#[path = "roles/stations.rs"]
mod stations;
#[path = "roles/viewer.rs"]
mod viewer;
