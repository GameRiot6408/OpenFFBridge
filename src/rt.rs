//! Clock, wake-up signals and precise waiting. On Windows these use the high-resolution timer,
//! because a normal sleep can overshoot by 15 ms. Elsewhere they only exist so the engine can be
//! tested.

use std::sync::OnceLock;
use std::time::Instant;

/// Seconds since the program started.
pub fn now() -> f64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_secs_f64()
}

pub use imp::*;

#[cfg(windows)]
mod imp {
    use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
    use windows::Win32::System::Threading::*;
    use windows::core::PCWSTR;

    /// Wakes one waiting thread. Setting it twice before anyone waits counts once.
    pub struct Signal(HANDLE);

    // SAFETY: event handles may be used from any thread.
    unsafe impl Send for Signal {}
    unsafe impl Sync for Signal {}

    impl Default for Signal {
        fn default() -> Self {
            // SAFETY: plain creation of an unnamed auto-reset event.
            Self(unsafe { CreateEventW(None, false, false, PCWSTR::null()) }.unwrap_or_default())
        }
    }

    impl Signal {
        pub fn set(&self) {
            // SAFETY: the handle lives as long as `self`.
            let _ = unsafe { SetEvent(self.0) };
        }

        pub fn handle(&self) -> HANDLE {
            self.0
        }

        /// Returns true if it was set, false if the time ran out.
        pub fn wait(&self, seconds: f64) -> bool {
            // SAFETY: the handle lives as long as `self`.
            unsafe { WaitForSingleObject(self.0, (seconds * 1000.0).ceil() as u32) == WAIT_OBJECT_0 }
        }
    }

    impl Drop for Signal {
        fn drop(&mut self) {
            // SAFETY: nobody else closes this handle.
            let _ = unsafe { CloseHandle(self.0) };
        }
    }

    /// Waits for less than a millisecond when asked to.
    pub struct Timer(HANDLE);

    // SAFETY: timer handles may be used from any thread.
    unsafe impl Send for Timer {}

    impl Default for Timer {
        fn default() -> Self {
            const ALL_ACCESS: u32 = 0x1F_0003;
            // SAFETY: plain creation of an unnamed timer. Before Windows 10 1803 there is no
            // high-resolution kind, so an ordinary one is the fallback.
            let timer = unsafe {
                CreateWaitableTimerExW(None, PCWSTR::null(), CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, ALL_ACCESS)
                    .or_else(|_| CreateWaitableTimerExW(None, PCWSTR::null(), 0, ALL_ACCESS))
            };
            Self(timer.unwrap_or_default())
        }
    }

    impl Timer {
        /// Waits until the signal is set or the time is over. Returns true for the signal.
        pub fn wait(&mut self, signal: &Signal, seconds: f64) -> bool {
            let due = -((seconds.max(0.0) * 1e7) as i64).max(1);
            // SAFETY: both handles are alive, and `due` outlives the call that reads it.
            unsafe {
                if self.0.is_invalid() || SetWaitableTimer(self.0, &due, 0, None, None, false).is_err() {
                    return signal.wait(seconds);
                }
                WaitForMultipleObjects(&[signal.0, self.0], false, 1_000) == WAIT_OBJECT_0
            }
        }
    }

    impl Drop for Timer {
        fn drop(&mut self) {
            // SAFETY: nobody else closes this handle.
            let _ = unsafe { CloseHandle(self.0) };
        }
    }

    /// For the two threads whose delay would be felt in the wheel.
    pub fn raise_thread_priority() {
        // SAFETY: changes only the calling thread.
        let _ = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL) };
    }

    /// Windows 11 slows down the timers of covered windows, and behind a fullscreen game this
    /// window is always covered.
    pub fn keep_timers_precise() {
        let state = PROCESS_POWER_THROTTLING_STATE {
            Version: PROCESS_POWER_THROTTLING_CURRENT_VERSION,
            ControlMask: PROCESS_POWER_THROTTLING_EXECUTION_SPEED | PROCESS_POWER_THROTTLING_IGNORE_TIMER_RESOLUTION,
            StateMask: 0,
        };
        // SAFETY: the structure and its size match the class.
        let _ = unsafe {
            SetProcessInformation(
                GetCurrentProcess(),
                ProcessPowerThrottling,
                (&raw const state).cast(),
                size_of_val(&state) as u32,
            )
        };
    }
}

#[cfg(not(windows))]
mod imp {
    use std::sync::{Condvar, Mutex};
    use std::time::Duration;

    #[derive(Default)]
    pub struct Signal {
        set: Mutex<bool>,
        changed: Condvar,
    }

    impl Signal {
        pub fn set(&self) {
            *self.set.lock().unwrap() = true;
            self.changed.notify_one();
        }

        pub fn wait(&self, seconds: f64) -> bool {
            let time = Duration::from_secs_f64(seconds.max(0.0));
            let guard = self.set.lock().unwrap();
            let (mut set, _) = self.changed.wait_timeout_while(guard, time, |set| !*set).unwrap();
            std::mem::take(&mut *set)
        }
    }

    #[derive(Default)]
    pub struct Timer {}

    impl Timer {
        pub fn wait(&mut self, signal: &Signal, seconds: f64) -> bool {
            signal.wait(seconds)
        }
    }

    pub fn raise_thread_priority() {}

    pub fn keep_timers_precise() {}
}
