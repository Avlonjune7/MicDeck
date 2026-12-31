//! Keep the 10 ms audio path ahead of ordinary CPU-bound jobs. This changes
//! only our own threads, never the process class or system-wide scheduling.
use std::marker::PhantomData;
use windows_sys::Win32::System::Threading::{
    GetCurrentThread, GetThreadPriority, SetThreadPriority, THREAD_PRIORITY_ABOVE_NORMAL,
    THREAD_PRIORITY_NORMAL,
};

// CPAL creates a dedicated WASAPI thread for each input stream. Its first
// callback only needs these thread-local calls, no service or executor wait.
pub fn raise_if_normal() -> bool {
    unsafe {
        let thread = GetCurrentThread();
        GetThreadPriority(thread) == THREAD_PRIORITY_NORMAL
            && SetThreadPriority(thread, THREAD_PRIORITY_ABOVE_NORMAL) != 0
    }
}

// Keep the guard on the thread which acquired it. In particular, a Tokio
// blocking thread can be reused for unrelated tasks after a diagnostic run.
pub struct AudioPriority(PhantomData<*mut ()>);

impl AudioPriority {
    pub fn enter() -> Option<Self> {
        if raise_if_normal() {
            Some(Self(PhantomData))
        } else {
            None
        }
    }
}

impl Drop for AudioPriority {
    fn drop(&mut self) {
        unsafe {
            let thread = GetCurrentThread();
            if GetThreadPriority(thread) == THREAD_PRIORITY_ABOVE_NORMAL {
                SetThreadPriority(thread, THREAD_PRIORITY_NORMAL);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thread_priority_is_scoped_and_respects_existing_settings() {
        std::thread::spawn(|| {
            let current = || unsafe { GetThreadPriority(GetCurrentThread()) };
            assert_eq!(current(), THREAD_PRIORITY_NORMAL);
            {
                let _guard = AudioPriority::enter().expect("raise audio thread");
                assert_eq!(current(), THREAD_PRIORITY_ABOVE_NORMAL);
                assert!(AudioPriority::enter().is_none());
                assert_eq!(current(), THREAD_PRIORITY_ABOVE_NORMAL);
            }
            assert_eq!(current(), THREAD_PRIORITY_NORMAL);
        })
        .join()
        .unwrap();
    }
}
