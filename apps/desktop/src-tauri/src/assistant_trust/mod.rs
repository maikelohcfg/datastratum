//! Durable trust records of assistants signed in through the loopback endpoint
//! (ADR 0027): the family store and its revocation journal.
mod backup;
mod commands;
mod host;
#[cfg(test)]
mod host_tests;
mod journal;
pub(crate) mod store;
#[cfg(test)]
mod tests;

pub(crate) use commands::*;
pub(crate) use host::{AssistantTrust, Links};
