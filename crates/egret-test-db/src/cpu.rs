//! The CPU time of the calling thread, for tests that bound what synchronous code costs
//! (a linear scan must not turn quadratic). Unlike the wall clock it does not count the time
//! the thread waits for a processor, so a loaded machine does not fail them.

use std::time::Duration;

/// Started on one thread and read on the same one: work handed to another thread is not seen.
pub struct Timer(Duration);

impl Timer {
    pub fn start() -> Self {
        Self(thread_time())
    }

    pub fn elapsed(&self) -> Duration {
        thread_time() - self.0
    }
}

fn thread_time() -> Duration {
    let mut time = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `time` is a valid `timespec` for the call to write.
    let answered = unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut time) };
    assert_eq!(answered, 0, "CLOCK_THREAD_CPUTIME_ID");
    Duration::new(time.tv_sec as u64, time.tv_nsec as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sleep_costs_nothing_and_work_is_counted() {
        let timer = Timer::start();
        std::thread::sleep(Duration::from_millis(300));
        assert!(timer.elapsed() < Duration::from_millis(100));
        let wall = std::time::Instant::now();
        while wall.elapsed() < Duration::from_secs(2) && timer.elapsed() < Duration::from_millis(20)
        {
            std::hint::black_box(0);
        }
        assert!(timer.elapsed() >= Duration::from_millis(20));
    }
}
