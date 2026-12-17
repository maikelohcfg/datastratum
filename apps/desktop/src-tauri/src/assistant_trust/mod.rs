//! Durable trust records of assistants signed in through the loopback endpoint
//! (ADR 0027): the family store and its revocation journal.
mod journal;
pub(crate) mod store;
#[cfg(test)]
mod tests;
