//! Bounded per-engine queue.
//!
//! Capacity is `--<engine>-max-queue-size`: the number of conversions that may run at once.
//! `0` means unbounded, which is Gotenberg's default. When the slots are taken, the request
//! answers `429` with `Retry-After: 1` **immediately** instead of queueing for thirty seconds
//! and failing with a `503` nobody can attribute (`docs/05` §4).

use std::sync::Arc;

use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::error::Error;

#[derive(Debug)]
pub struct Queue {
    engine: &'static str,
    slots: Option<Arc<Semaphore>>,
}

/// Holds a slot for as long as the conversion runs; dropped on completion, cancellation
/// included, so a disconnected client never keeps the engine busy.
#[derive(Debug)]
pub struct Slot {
    _permit: Option<OwnedSemaphorePermit>,
}

impl Queue {
    pub fn new(engine: &'static str, capacity: usize) -> Self {
        let slots = (capacity > 0).then(|| Arc::new(Semaphore::new(capacity)));
        Self { engine, slots }
    }

    /// Takes a slot or refuses the request now.
    pub fn acquire(&self) -> Result<Slot, Error> {
        let Some(slots) = &self.slots else {
            return Ok(Slot { _permit: None });
        };
        match slots.clone().try_acquire_owned() {
            Ok(permit) => Ok(Slot {
                _permit: Some(permit),
            }),
            Err(_) => Err(Error::QueueFull(format!(
                "the {} queue is full, retry shortly",
                self.engine
            ))),
        }
    }

    /// Zero: every accepted request starts at once. Kept as a real measurement so the header
    /// says something true once a queue with waiting exists.
    pub fn waited_ms(&self) -> u64 {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_capacity_never_refuses() {
        let queue = Queue::new("libreoffice", 0);
        let mut slots = Vec::new();
        for _ in 0..100 {
            slots.push(queue.acquire().expect("unbounded"));
        }
    }

    #[test]
    fn the_capacity_is_the_number_of_concurrent_conversions() {
        let queue = Queue::new("libreoffice", 1);
        let slot = queue.acquire().expect("first slot");
        let refused = queue.acquire().expect_err("second request is refused");
        assert_eq!(refused.status(), axum::http::StatusCode::TOO_MANY_REQUESTS);
        assert!(refused.detail().contains("libreoffice queue is full"));
        drop(slot);
        queue.acquire().expect("the slot is free again");
    }
}
