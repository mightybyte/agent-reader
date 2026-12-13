//! Fixture for the Rust summarizer.
//!
//! Exercised by `tests/rust.rs`. Everything below is deliberately shaped: the
//! impl blocks hold several `fn`s each, because that is the structure the
//! summarizer exists to expose.

use std::collections::HashMap;
use std::fmt;

/// A session that has been started but not yet closed.
///
/// The doc comment is part of the item: `agr -x Session` returns it.
#[derive(Debug, Clone, PartialEq)]
#[serde(rename = "session")]
pub struct Session {
    pub id: u64,
    pub name: String,
}

/// Where a session is in its lifecycle.
pub enum Phase {
    Opening,
    Open,
    Closed { at: u64 },
}

/// Something that can be written to.
pub trait Sink {
    /// Write one record.
    fn write(&mut self, bytes: &[u8]) -> usize;

    /// Flush anything buffered.
    fn flush(&mut self);
}

pub type SessionId = u64;

pub const DEFAULT_TIMEOUT: u64 = 30;

pub static mut COUNTER: u64 = 0;

macro_rules! count {
    ($x:expr) => {
        $x + 1
    };
}

/// A pool of sessions.
pub struct Pool<T> {
    items: HashMap<u64, T>,
    next_id: u64,
}

impl<T> Pool<T> {
    pub fn new() -> Pool<T> {
        Pool {
            items: HashMap::new(),
            next_id: 0,
        }
    }

    pub fn open(&mut self, name: &str) -> SessionId {
        self.next_id += 1;
        self.next_id
    }

    pub fn close(&mut self, id: SessionId) -> bool {
        self.items.remove(&id).is_some()
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
}

impl fmt::Display for Session {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "session {}", self.id)
    }
}

impl fmt::Debug for Phase {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Phase::Opening => f.write_str("opening"),
            Phase::Open => f.write_str("open"),
            Phase::Closed { at } => write!(f, "closed at {at}"),
        }
    }
}

impl<A: Clone + fmt::Display> Sink for Pool<A> {
    fn write(&mut self, bytes: &[u8]) -> usize {
        bytes.len()
    }

    fn flush(&mut self) {}
}

mod diagnostics {
    pub fn record(_message: &str) {}

    pub fn reset() {}
}

fn free_function(a: u8, b: u8) -> u8 {
    a + b
}
