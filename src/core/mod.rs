//! Everything that can be worked out without touching Windows: how inputs become a wheel,
//! how a game's force feedback becomes torque, and what keeps that torque safe.

pub mod assign;
pub mod axis;
pub mod config;
pub mod devices;
pub mod forces;
pub mod hiding;
pub mod mapping;
pub mod mixer;
pub mod numbers;
pub mod pid;
pub mod safety;
pub mod telemetry;
pub mod wheel;
