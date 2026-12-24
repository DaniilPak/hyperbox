//! The person's changes (archive, delete, move, a mark) on their way to the store. The list shows
//! them at once and the store has them a moment later; a process that ends in between loses them.

use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::Duration;

#[derive(Default)]
pub struct Changes {
    running: Mutex<usize>,
    ended: Condvar,
}

/// One change on its way: it counts until this goes, also when its task was cancelled.
pub struct Running(Arc<Changes>);

impl Changes {
    pub fn start(self: &Arc<Self>) -> Running {
        *self.running.lock().unwrap_or_else(PoisonError::into_inner) += 1;
        Running(Arc::clone(self))
    }

    /// Waits until no change is on its way, at most `limit`. False: one still was.
    pub fn wait(&self, limit: Duration) -> bool {
        let running = self.running.lock().unwrap_or_else(PoisonError::into_inner);
        let (running, _) = self
            .ended
            .wait_timeout_while(running, limit, |n| *n > 0)
            .unwrap_or_else(PoisonError::into_inner);
        *running == 0
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        *self
            .0
            .running
            .lock()
            .unwrap_or_else(PoisonError::into_inner) -= 1;
        self.0.ended.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_quit_waits_for_the_changes_on_their_way() {
        let changes = Arc::new(Changes::default());
        assert!(changes.wait(Duration::ZERO), "nothing is on its way");
        let (first, second) = (changes.start(), changes.start());
        drop(first);
        assert!(
            !changes.wait(Duration::from_millis(20)),
            "one change still runs"
        );
        let slow = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            drop(second);
        });
        assert!(
            changes.wait(Duration::from_secs(10)),
            "the last change ended"
        );
        slow.join().unwrap();
    }
}
