//! Shared test code. Other crates use it as a dev-dependency.
//! See `design/testing#shared-rules`.

pub mod clock;
pub mod db;
pub mod fixtures;
pub mod generators;
pub mod ids;
pub mod model;
pub mod oidc;
pub mod scenario;

pub use clock::FakeClock;
pub use ids::SeededIds;
