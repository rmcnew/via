//! Effect dispatch (design §4.7, D35).
//!
//! The event loop never waits for a service. Requests go out with `try_send` on bounded
//! channels; when a queue is full the request fails at once instead of blocking, and the core
//! is told so: a file that could not be queued for reading gets a [`LoadFailureKind::Busy`]
//! result, so its buffer never waits for a read that will not happen. Latest-wins work (syntax, search previews, picker queries, arriving with
//! M2 and M3) goes through a [`LatestSlot`], where a newer request replaces an older one.

use std::collections::HashMap;

use futures::StreamExt;
use tokio::sync::{mpsc, watch};
use tokio_util::time::DelayQueue;
use tokio_util::time::delay_queue::Key;

use crate::core::event::{
    Effect, Event, ExitStatus, LoadFailure, LoadFailureKind, ServiceMessage, TimerId,
};
use crate::files::FileRequest;

/// A one-slot channel where each new value replaces the previous one: a worker always sees the
/// newest request, and older ones are dropped unprocessed.
///
/// # Examples
///
/// ```
/// use vied::app::dispatch::LatestSlot;
///
/// let (slot, receiver) = LatestSlot::new();
/// slot.publish(1);
/// slot.publish(2);
/// assert_eq!(*receiver.borrow(), Some(2));
/// ```
#[derive(Debug)]
pub struct LatestSlot<T> {
    sender: watch::Sender<Option<T>>,
}

impl<T> LatestSlot<T> {
    /// Creates a slot and the worker's receiver.
    #[must_use]
    pub fn new() -> (Self, watch::Receiver<Option<T>>) {
        let (sender, receiver) = watch::channel(None);
        (Self { sender }, receiver)
    }

    /// Replaces the pending value; never waits.
    pub fn publish(&self, value: T) {
        self.sender.send_replace(Some(value));
    }
}

/// Carries out the core's effects.
#[derive(Debug)]
pub struct Dispatcher {
    files: mpsc::Sender<FileRequest>,
    timers: DelayQueue<TimerId>,
    timer_keys: HashMap<TimerId, Key>,
}

impl Dispatcher {
    /// Creates a dispatcher that sends file requests to `files`.
    #[must_use]
    pub fn new(files: mpsc::Sender<FileRequest>) -> Self {
        Self {
            files,
            timers: DelayQueue::new(),
            timer_keys: HashMap::new(),
        }
    }

    /// Carries out one effect without waiting. Events the core must see in reply (such as a
    /// failed request) are appended to `feedback`. Returns the exit status for
    /// [`Effect::Exit`].
    pub fn dispatch(&mut self, effect: Effect, feedback: &mut Vec<Event>) -> Option<ExitStatus> {
        match effect {
            Effect::LoadFile { buffer, location } => {
                let request = FileRequest::Load { buffer, location };
                if let Err(error) = self.files.try_send(request) {
                    tracing::warn!(%error, "could not queue a file to read");
                    let (kind, detail) = match error {
                        mpsc::error::TrySendError::Full(_) => {
                            (LoadFailureKind::Busy, "the file service is busy")
                        }
                        mpsc::error::TrySendError::Closed(_) => {
                            (LoadFailureKind::Other, "the file service has stopped")
                        }
                    };
                    feedback.push(Event::Service(ServiceMessage::FileLoaded {
                        buffer,
                        result: Err(LoadFailure {
                            kind,
                            detail: detail.to_string(),
                        }),
                    }));
                }
                None
            }
            Effect::SetTimer { id, after } => {
                if let Some(key) = self.timer_keys.remove(&id) {
                    self.timers.remove(&key);
                }
                let key = self.timers.insert(id, after);
                self.timer_keys.insert(id, key);
                None
            }
            Effect::CancelTimer { id } => {
                if let Some(key) = self.timer_keys.remove(&id) {
                    self.timers.remove(&key);
                }
                None
            }
            Effect::Exit(status) => Some(status),
        }
    }

    /// Returns `true` if any timer is pending.
    #[must_use]
    pub fn has_timers(&self) -> bool {
        !self.timers.is_empty()
    }

    /// Waits for the next timer; only call when [`Dispatcher::has_timers`] is `true`.
    pub async fn next_timer(&mut self) -> Option<TimerId> {
        let expired = self.timers.next().await?;
        let id = expired.into_inner();
        self.timer_keys.remove(&id);
        Some(id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::buffer::BufferId;
    use crate::core::location::{EnvPath, Location};
    use std::time::Duration;

    fn load_effect() -> Effect {
        Effect::LoadFile {
            buffer: BufferId::default(),
            location: Location::local(EnvPath::new("/f").expect("absolute path")),
        }
    }

    fn failure(feedback: &[Event]) -> Option<(BufferId, LoadFailureKind)> {
        match feedback {
            [
                Event::Service(ServiceMessage::FileLoaded {
                    buffer,
                    result: Err(failure),
                }),
            ] => Some((*buffer, failure.kind)),
            _ => None,
        }
    }

    #[tokio::test]
    async fn a_full_queue_fails_the_load_instead_of_blocking() {
        let (tx, _rx) = mpsc::channel(1);
        let mut dispatcher = Dispatcher::new(tx);
        let mut feedback = Vec::new();
        assert_eq!(dispatcher.dispatch(load_effect(), &mut feedback), None);
        assert!(feedback.is_empty());
        assert_eq!(dispatcher.dispatch(load_effect(), &mut feedback), None);
        // The buffer is told its file will not be read, so it never waits in Loading
        // (finding M0-1.2).
        assert_eq!(
            failure(&feedback),
            Some((BufferId::default(), LoadFailureKind::Busy))
        );
    }

    #[tokio::test]
    async fn a_stopped_file_service_fails_the_load() {
        let (tx, rx) = mpsc::channel(1);
        drop(rx);
        let mut dispatcher = Dispatcher::new(tx);
        let mut feedback = Vec::new();
        assert_eq!(dispatcher.dispatch(load_effect(), &mut feedback), None);
        assert_eq!(
            failure(&feedback),
            Some((BufferId::default(), LoadFailureKind::Other))
        );
    }

    #[tokio::test(start_paused = true)]
    async fn timers_fire_and_can_be_replaced_or_cancelled() {
        let (tx, _rx) = mpsc::channel(1);
        let mut dispatcher = Dispatcher::new(tx);
        let mut feedback = Vec::new();
        let _ = dispatcher.dispatch(
            Effect::SetTimer {
                id: TimerId(1),
                after: Duration::from_secs(5),
            },
            &mut feedback,
        );
        let _ = dispatcher.dispatch(
            Effect::SetTimer {
                id: TimerId(2),
                after: Duration::from_secs(1),
            },
            &mut feedback,
        );
        let _ = dispatcher.dispatch(
            Effect::SetTimer {
                id: TimerId(1),
                after: Duration::from_secs(2),
            },
            &mut feedback,
        );
        assert_eq!(dispatcher.next_timer().await, Some(TimerId(2)));
        assert_eq!(dispatcher.next_timer().await, Some(TimerId(1)));
        assert!(!dispatcher.has_timers());
        let _ = dispatcher.dispatch(
            Effect::SetTimer {
                id: TimerId(3),
                after: Duration::from_secs(1),
            },
            &mut feedback,
        );
        let _ = dispatcher.dispatch(Effect::CancelTimer { id: TimerId(3) }, &mut feedback);
        assert!(!dispatcher.has_timers());
    }

    #[tokio::test]
    async fn the_latest_slot_keeps_only_the_newest_value() {
        let (slot, mut receiver) = LatestSlot::new();
        for i in 0..10 {
            slot.publish(i);
        }
        assert!(receiver.changed().await.is_ok());
        assert_eq!(*receiver.borrow_and_update(), Some(9));
    }
}
