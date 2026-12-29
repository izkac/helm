//! Latest-request-wins runner for one kind of background Git read.
//!
//! Starting a request cancels the one before it and replaces any request still
//! waiting. One worker thread serves them in turn, so rapid cursor movement
//! runs at most one Git process and one extra thread at a time.

use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, SyncSender, TryRecvError};
use std::sync::{Arc, Mutex, PoisonError};

pub enum Poll<T> {
    Idle,
    Pending,
    Done(io::Result<T>),
}

type Work<T> = Box<dyn FnOnce(&AtomicBool) -> io::Result<T> + Send>;

struct Request<T> {
    work: Work<T>,
    cancel: Arc<AtomicBool>,
    send: SyncSender<io::Result<T>>,
}

struct Slot<T> {
    /// The newest request not taken by the worker yet.
    next: Option<Request<T>>,
    worker_alive: bool,
}

struct Job<T> {
    cancel: Arc<AtomicBool>,
    receive: Receiver<io::Result<T>>,
}

pub struct Latest<T> {
    current: Option<Job<T>>,
    slot: Arc<Mutex<Slot<T>>>,
}

impl<T> Default for Latest<T> {
    fn default() -> Self {
        Self {
            current: None,
            slot: Arc::new(Mutex::new(Slot {
                next: None,
                worker_alive: false,
            })),
        }
    }
}

impl<T: Send + 'static> Latest<T> {
    pub fn start(
        &mut self,
        work: impl FnOnce(&AtomicBool) -> io::Result<T> + Send + 'static,
    ) -> io::Result<()> {
        self.cancel();
        let cancel = Arc::new(AtomicBool::new(false));
        let (send, receive) = mpsc::sync_channel(1);
        let mut slot = self.slot.lock().unwrap_or_else(PoisonError::into_inner);
        // A request still waiting was superseded; it never runs.
        slot.next = Some(Request {
            work: Box::new(work),
            cancel: Arc::clone(&cancel),
            send,
        });
        if !slot.worker_alive {
            let shared = Arc::clone(&self.slot);
            std::thread::Builder::new()
                .name("quickthorn-git-read".into())
                .spawn(move || serve(&shared))
                .inspect_err(|_| slot.next = None)?;
            slot.worker_alive = true;
        }
        drop(slot);
        self.current = Some(Job { cancel, receive });
        Ok(())
    }

    /// A request runs or waits; its result is not polled yet.
    pub fn is_pending(&self) -> bool {
        self.current.is_some()
    }

    /// Signal the running request and forget its result.
    pub fn cancel(&mut self) {
        if let Some(job) = self.current.take() {
            job.cancel.store(true, Ordering::Release);
        }
    }

    pub fn poll(&mut self) -> Poll<T> {
        let Some(job) = &self.current else {
            return Poll::Idle;
        };
        let result = match job.receive.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return Poll::Pending,
            Err(TryRecvError::Disconnected) => Err(io::Error::other("The Git read stopped")),
        };
        self.current = None;
        Poll::Done(result)
    }
}

fn serve<T>(slot: &Mutex<Slot<T>>) {
    /// A panicking request must not leave a dead worker marked alive.
    struct Alive<'a, T>(&'a Mutex<Slot<T>>);
    impl<T> Drop for Alive<'_, T> {
        fn drop(&mut self) {
            if std::thread::panicking() {
                let mut slot = self.0.lock().unwrap_or_else(PoisonError::into_inner);
                slot.worker_alive = false;
                slot.next = None;
            }
        }
    }
    let _alive = Alive(slot);
    loop {
        let request = {
            let mut slot = slot.lock().unwrap_or_else(PoisonError::into_inner);
            match slot.next.take() {
                Some(request) => request,
                None => {
                    slot.worker_alive = false;
                    return;
                }
            }
        };
        let result = if request.cancel.load(Ordering::Acquire) {
            Err(io::ErrorKind::Interrupted.into())
        } else {
            (request.work)(&request.cancel)
        };
        let _ = request.send.send(result);
    }
}

impl<T> Drop for Latest<T> {
    fn drop(&mut self) {
        if let Some(job) = &self.current {
            job.cancel.store(true, Ordering::Release);
        }
    }
}
