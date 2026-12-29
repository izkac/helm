//! Job-owned reusable workers. A call drains before the next barrier runs.
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc};
use std::thread::{self, JoinHandle};

type Work = Box<dyn FnOnce() + Send>;

/// Runs `work` over `items` on up to `width` threads, this one included, and
/// returns the answers in order. Nothing new starts once `halted` or after an
/// answer `ends` the run, so the answers always belong to the leading items.
pub(crate) fn run_side_by_side<T: Sync, R: Send>(
    width: usize,
    items: &[T],
    work: impl Fn(usize, &T) -> R + Sync,
    ends: impl Fn(&R) -> bool + Sync,
    halted: impl Fn() -> bool + Sync,
) -> Vec<R> {
    let next = AtomicUsize::new(0);
    let ended = AtomicBool::new(false);
    let worker = || {
        let mut answers = Vec::new();
        while !ended.load(Ordering::Acquire) && !halted() {
            let index = next.fetch_add(1, Ordering::Relaxed);
            let Some(item) = items.get(index) else { break };
            let answer = work(index, item);
            if ends(&answer) {
                ended.store(true, Ordering::Release);
            }
            answers.push((index, answer));
        }
        answers
    };
    let mut answers = thread::scope(|scope| {
        // A thread the system refuses leaves its share to the others.
        let helpers: Vec<_> = (1..width.min(items.len()))
            .filter_map(|_| {
                thread::Builder::new()
                    .name("quickthorn-item".into())
                    .spawn_scoped(scope, worker)
                    .ok()
            })
            .collect();
        let mut answers = worker();
        for helper in helpers {
            match helper.join() {
                Ok(more) => answers.extend(more),
                Err(panic) => std::panic::resume_unwind(panic),
            }
        }
        answers
    });
    answers.sort_unstable_by_key(|(index, _)| *index);
    answers.into_iter().map(|(_, answer)| answer).collect()
}

#[derive(Default)]
pub(crate) struct JobWorkers {
    senders: Vec<mpsc::SyncSender<Work>>,
    threads: Vec<JoinHandle<()>>,
}

impl JobWorkers {
    pub(crate) fn run(
        &mut self,
        width: usize,
        operation: impl Fn() + Send + Sync + 'static,
    ) -> std::io::Result<()> {
        while self.senders.len() < width {
            let (sender, receiver) = mpsc::sync_channel::<Work>(1);
            let worker = thread::Builder::new()
                .name("quickthorn-item".into())
                .spawn(move || {
                    while let Ok(work) = receiver.recv() {
                        work();
                    }
                })?;
            self.senders.push(sender);
            self.threads.push(worker);
        }
        let operation = Arc::new(operation);
        let (done, completed) = mpsc::channel();
        for sender in self.senders.iter().take(width) {
            let operation = Arc::clone(&operation);
            let done = done.clone();
            // A failed send drops its completion sender. Still drain every
            // successfully dispatched worker before reporting the failure.
            let _ = sender.send(Box::new(move || {
                operation();
                let _ = done.send(());
            }));
        }
        drop(done);
        if completed.iter().count() != width {
            return Err(std::io::Error::other("an item worker stopped unexpectedly"));
        }
        Ok(())
    }
}

impl Drop for JobWorkers {
    fn drop(&mut self) {
        self.senders.clear();
        for worker in self.threads.drain(..) {
            let _ = worker.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn side_by_side_answers_are_the_leading_ones_in_order() {
        let items: Vec<usize> = (0..500).collect();
        let all = run_side_by_side(4, &items, |i, x| i + x, |_| false, || false);
        assert_eq!(all, items.iter().map(|x| x * 2).collect::<Vec<_>>());

        let ran = AtomicUsize::new(0);
        let some = run_side_by_side(
            4,
            &items,
            |i, _| {
                ran.fetch_add(1, Ordering::Relaxed);
                i
            },
            |i| *i == 40,
            || false,
        );
        assert!((41..=44).contains(&some.len()), "{}", some.len());
        assert_eq!(some, items[..some.len()]);
        assert_eq!(some.len(), ran.load(Ordering::Relaxed), "all are reported");

        assert!(run_side_by_side(4, &items, |i, _| i, |_| false, || true).is_empty());
    }
}
