//! A timer that follows the wall clock.

use std::io;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};

use jiff::Timestamp;
use rustix::io::Errno;
use rustix::time::{
    Itimerspec, TimerfdClockId, TimerfdFlags, TimerfdTimerFlags, Timespec, timerfd_create,
    timerfd_settime,
};

/// Becomes readable at the time it was set to, also if that passed during a
/// suspend, and when the clock is changed. The timers of `calloop` do neither:
/// they stand still during a suspend.
pub struct WallTimer(OwnedFd);

impl WallTimer {
    pub fn new() -> io::Result<Self> {
        let flags = TimerfdFlags::CLOEXEC | TimerfdFlags::NONBLOCK;
        Ok(Self(timerfd_create(TimerfdClockId::Realtime, flags)?))
    }

    /// Replaces the time set before. Returns `false` if the clock was changed
    /// since then, so `time` may have been worked out from the old clock.
    pub fn set(&self, time: Timestamp) -> io::Result<bool> {
        let zero = Timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        let time = Itimerspec {
            it_interval: zero,
            it_value: Timespec {
                tv_sec: time.as_second(),
                tv_nsec: time.subsec_nanosecond().into(),
            },
        };
        let flags = TimerfdTimerFlags::ABSTIME | TimerfdTimerFlags::CANCEL_ON_SET;
        match timerfd_settime(&self.0, flags, &time) {
            Ok(_) => Ok(true),
            Err(Errno::CANCELED) => Ok(false),
            Err(error) => Err(error.into()),
        }
    }

    /// Makes it not readable any more, until the next time.
    pub fn clear(&self) -> io::Result<()> {
        match rustix::io::read(&self.0, &mut [0; 8]) {
            // `CANCELED` means that the clock was changed.
            Ok(_) | Err(Errno::CANCELED | Errno::AGAIN | Errno::INTR) => Ok(()),
            Err(error) => Err(error.into()),
        }
    }
}

impl AsFd for WallTimer {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::SignedDuration;
    use std::time::{Duration, Instant};

    use calloop::generic::Generic;
    use calloop::{EventLoop, Interest, Mode, PostAction};

    /// Waits for the timer for up to a second.
    fn fires(timer: &WallTimer) -> bool {
        let mut events = EventLoop::<bool>::try_new().unwrap();
        let source = Generic::new(
            timer.as_fd().try_clone_to_owned().unwrap(),
            Interest::READ,
            Mode::Level,
        );
        let handle = events.handle();
        handle
            .insert_source(source, |_, _, fired| {
                *fired = true;
                Ok(PostAction::Remove)
            })
            .unwrap();
        let mut fired = false;
        events.dispatch(Duration::from_secs(1), &mut fired).unwrap();
        fired
    }

    #[test]
    fn fires_at_a_time_and_only_once() {
        let timer = WallTimer::new().unwrap();
        let start = Instant::now();
        let time = Timestamp::now() + SignedDuration::from_millis(50);
        assert!(timer.set(time).unwrap());
        assert!(fires(&timer));
        assert!(start.elapsed() >= Duration::from_millis(45));
        timer.clear().unwrap();
        assert!(!fires(&timer));
    }

    #[test]
    fn a_time_in_the_past_fires_at_once() {
        let timer = WallTimer::new().unwrap();
        let time = Timestamp::now() - SignedDuration::from_hours(2);
        assert!(timer.set(time).unwrap());
        assert!(fires(&timer));
    }
}
