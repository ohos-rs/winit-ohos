use std::sync::{
    atomic::{AtomicBool, Ordering},
    OnceLock,
};

#[derive(Default)]
pub(crate) struct MainWake {
    requested: AtomicBool,
    waker: OnceLock<Box<dyn Fn() + Send + Sync>>,
}

impl std::fmt::Debug for MainWake {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MainWake").finish_non_exhaustive()
    }
}

impl MainWake {
    pub(crate) fn set_waker(&self, waker: impl Fn() + Send + Sync + 'static) {
        assert!(self.waker.set(Box::new(waker)).is_ok());
    }

    pub(crate) fn notify(&self) {
        if self.requested.swap(true, Ordering::AcqRel) {
            return;
        }
        if let Some(waker) = self.waker.get() {
            waker();
        } else {
            self.requested.store(false, Ordering::Release);
        }
    }

    pub(crate) fn begin_turn(&self) {
        self.requested.store(false, Ordering::Release);
    }
}
