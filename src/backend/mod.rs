//! Everything that talks to the outside world: git, Gradle, adb, the chat program, files.
//! Knows nothing about the interface.

pub mod android;
pub mod chat;
pub mod config;
pub mod downloads;
pub mod error;
pub mod events;
pub mod fs;
pub mod git;
pub mod gradle;
pub mod locale;
pub mod logcat;
pub mod mirror;
pub mod modules;
pub mod network;
pub mod paths;
pub mod performance;
pub mod process;
pub mod screens;
pub mod sdk;
pub mod search;
pub mod shell_env;
pub mod unit_tests;
pub mod wireless;

#[cfg(test)]
mod smoke;
