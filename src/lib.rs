//! OpenFFBridge turns separate DIY controllers into one wheel that every game understands.

#[cfg(windows)]
pub mod app;
pub mod core;
#[cfg(all(windows, feature = "demo"))]
pub mod demo;
pub mod engine;
pub mod rt;
#[cfg(windows)]
pub mod sys;
#[cfg(windows)]
pub mod ui;
