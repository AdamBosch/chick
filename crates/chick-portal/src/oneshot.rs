//! Hands one value from a thread to a D-Bus method that waits for it.

use std::future::Future;
use std::io;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll, Waker};

struct Shared<T> {
    value: Option<T>,
    waker: Option<Waker>,
    /// The sender is gone.
    closed: bool,
}

pub struct Sender<T>(Arc<Mutex<Shared<T>>>);

/// Gives `None` if the sender is dropped without sending, such as after a panic.
pub struct Receiver<T>(Arc<Mutex<Shared<T>>>);

pub fn channel<T>() -> (Sender<T>, Receiver<T>) {
    let shared = Arc::new(Mutex::new(Shared {
        value: None,
        waker: None,
        closed: false,
    }));
    (Sender(shared.clone()), Receiver(shared))
}

fn lock<T>(shared: &Mutex<Shared<T>>) -> MutexGuard<'_, Shared<T>> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

impl<T> Sender<T> {
    pub fn send(self, value: T) {
        // Dropping `self` wakes up the other side.
        lock(&self.0).value = Some(value);
    }
}

impl<T> Drop for Sender<T> {
    fn drop(&mut self) {
        let waker = {
            let mut shared = lock(&self.0);
            shared.closed = true;
            shared.waker.take()
        };
        if let Some(waker) = waker {
            waker.wake();
        }
    }
}

impl<T> Future for Receiver<T> {
    type Output = Option<T>;

    fn poll(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Option<T>> {
        let mut shared = lock(&self.0);
        if shared.value.is_some() || shared.closed {
            return Poll::Ready(shared.value.take());
        }
        shared.waker = Some(context.waker().clone());
        Poll::Pending
    }
}

/// Runs something that blocks on a thread of its own, so that other D-Bus calls
/// are answered meanwhile.
pub async fn unblock<T: Send + 'static>(
    name: &str,
    work: impl FnOnce() -> T + Send + 'static,
) -> io::Result<T> {
    let (sender, receiver) = channel();
    std::thread::Builder::new()
        .name(name.into())
        .spawn(move || sender.send(work()))?;
    let ended = || io::Error::other(format!("the thread {name:?} ended early"));
    receiver.await.ok_or_else(ended)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn waits_for_the_value() {
        let late = unblock("late", || {
            std::thread::sleep(Duration::from_millis(30));
            7
        });
        assert_eq!(zbus::block_on(late).unwrap(), 7);
        let (sender, receiver) = channel();
        sender.send(8);
        assert_eq!(zbus::block_on(receiver), Some(8));
    }

    #[test]
    fn notices_a_lost_sender() {
        let (sender, receiver) = channel::<()>();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(30));
            drop(sender);
        });
        assert_eq!(zbus::block_on(receiver), None);
    }
}
