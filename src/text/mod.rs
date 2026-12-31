//! Pure text logic: no interface, no files, no processes.

// First: its macros are used in the others.
#[macro_use]
pub mod lang;

pub mod android_xml;
pub mod binary;
pub mod build_progress;
pub mod chat_protocol;
pub mod chat_steps;
pub mod chat_tasks;
pub mod completion;
pub mod console_level;
pub mod diff;
pub mod downloads;
pub mod events;
pub mod git_blame;
pub mod git_changes;
pub mod git_graph;
pub mod git_patch;
pub mod git_refs;
pub mod git_status;
pub mod gradle_command;
pub mod gradle_modules;
pub mod highlight;
pub mod http;
pub mod jwt;
pub mod limits;
pub mod logcat;
pub mod markdown;
pub mod performance;
pub mod screens;
pub mod search;
pub mod test_run;
pub mod time;
pub mod traffic;
pub mod versions;
pub mod video;
pub mod websocket;
