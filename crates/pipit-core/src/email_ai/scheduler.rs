use std::{
    collections::VecDeque,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
};
use tokio::sync::Notify;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Priority {
    ConnectionTest,
    Foreground,
    Workspace,
    Background,
}

struct Waiting {
    id: u64,
    priority: Priority,
    signal: Arc<Signal>,
}

#[derive(Default)]
struct Signal {
    granted: AtomicBool,
    ready: Notify,
}

struct State {
    limit: usize,
    active: usize,
    last_id: u64,
    waiting: VecDeque<Waiting>,
}

impl State {
    fn dispatch(&mut self) {
        while self.active < self.limit {
            let Some((index, _)) = self
                .waiting
                .iter()
                .enumerate()
                .min_by_key(|(_, entry)| entry.priority)
            else {
                break;
            };
            let entry = self.waiting.remove(index).expect("waiting index");
            self.active += 1;
            entry.signal.granted.store(true, Ordering::Release);
            entry.signal.ready.notify_one();
        }
    }
}

#[derive(Clone)]
pub(super) struct AiScheduler(Arc<Mutex<State>>);

impl AiScheduler {
    pub(super) fn new(limit: usize) -> Self {
        Self(Arc::new(Mutex::new(State {
            limit,
            active: 0,
            last_id: 0,
            waiting: VecDeque::new(),
        })))
    }

    pub(super) fn set_limit(&self, limit: usize) {
        let mut state = self
            .0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.limit = limit;
        state.dispatch();
    }

    pub(super) fn enqueue(&self, priority: Priority) -> Ticket {
        let mut state = self
            .0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.last_id += 1;
        let id = state.last_id;
        let signal = Arc::new(Signal::default());
        state.waiting.push_back(Waiting {
            id,
            priority,
            signal: signal.clone(),
        });
        state.dispatch();
        Ticket {
            scheduler: self.clone(),
            signal,
            id,
        }
    }

    pub(super) async fn acquire(&self, priority: Priority) -> Ticket {
        let ticket = self.enqueue(priority);
        ticket.wait().await;
        ticket
    }

    pub(super) fn reprioritize(&self, id: u64, priority: Priority) {
        let mut state = self
            .0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(index) = state
            .waiting
            .iter()
            .position(|entry| entry.id == id && priority != entry.priority)
        {
            let mut entry = state.waiting.remove(index).expect("waiting index");
            entry.priority = priority;
            state.waiting.push_back(entry);
        }
    }
}

pub(super) struct Ticket {
    scheduler: AiScheduler,
    signal: Arc<Signal>,
    pub(super) id: u64,
}

impl Ticket {
    pub(super) async fn wait(&self) {
        while !self.signal.granted.load(Ordering::Acquire) {
            let notified = self.signal.ready.notified();
            if self.signal.granted.load(Ordering::Acquire) {
                break;
            }
            notified.await;
        }
    }
}

impl Drop for Ticket {
    fn drop(&mut self) {
        let mut state = self
            .scheduler
            .0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if self.signal.granted.load(Ordering::Acquire) {
            state.active -= 1;
        } else {
            state.waiting.retain(|entry| entry.id != self.id);
        }
        state.dispatch();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn granted(ticket: &Ticket) -> bool {
        ticket.signal.granted.load(Ordering::Acquire)
    }

    #[test]
    fn dispatches_by_priority_then_fifo_and_removes_cancelled_waiters() {
        let scheduler = AiScheduler::new(1);
        let running = scheduler.enqueue(Priority::Background);
        let first = scheduler.enqueue(Priority::Background);
        let promoted = scheduler.enqueue(Priority::Background);
        let workspace = scheduler.enqueue(Priority::Workspace);
        let cancelled = scheduler.enqueue(Priority::ConnectionTest);
        let test = scheduler.enqueue(Priority::ConnectionTest);
        let foreground = scheduler.enqueue(Priority::Foreground);
        scheduler.reprioritize(promoted.id, Priority::Foreground);
        drop(cancelled);
        assert!(!granted(&test));
        drop(running);
        assert!(granted(&test));
        assert!(!granted(&foreground));
        drop(test);
        assert!(granted(&foreground));
        drop(foreground);
        assert!(granted(&promoted));
        drop(promoted);
        assert!(granted(&workspace));
        drop(workspace);
        assert!(granted(&first));
    }

    #[test]
    fn changes_limits_without_interrupting_active_slots() {
        let scheduler = AiScheduler::new(3);
        let active: Vec<_> = (0..3)
            .map(|_| scheduler.enqueue(Priority::Background))
            .collect();
        assert!(active.iter().all(granted));
        let next = scheduler.enqueue(Priority::Foreground);
        let after = scheduler.enqueue(Priority::Foreground);
        scheduler.set_limit(1);
        for ticket in active {
            assert!(!granted(&next));
            drop(ticket);
        }
        assert!(granted(&next));
        assert!(!granted(&after));
        scheduler.set_limit(2);
        assert!(granted(&after));
    }
}
