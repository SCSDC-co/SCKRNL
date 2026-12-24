use core::arch::asm;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use spinning_top::Spinlock;
use spinning_top::guard::SpinlockGuard;
use spinning_top::lock_api;

const SPIN_LIMIT: u32 = 1 << 26;

fn mask_irq() -> u64 {
    let daif: u64;
    unsafe {
        asm!(
            "mrs {daif}, DAIF",
            "msr DAIFSet, #2",
            "isb",
            daif = out(reg) daif,
            options(nostack)
        );
    }
    daif
}

fn restore_daif(daif: u64) {
    unsafe {
        asm!(
            "msr DAIF, {daif}",
            "isb",
            daif = in(reg) daif,
            options(nostack)
        );
    }
}

pub struct IrqGuard(u64);

impl IrqGuard {
    pub fn new() -> Self {
        IrqGuard(mask_irq())
    }
}

impl Drop for IrqGuard {
    fn drop(&mut self) {
        restore_daif(self.0);
    }
}

pub struct IrqLock<T> {
    inner: Spinlock<T>,
}

impl<T> IrqLock<T> {
    pub const fn new(v: T) -> Self {
        IrqLock {
            inner: Spinlock::new(v),
        }
    }

    pub fn with<R>(&self, f: impl FnOnce(&mut T) -> R) -> R {
        // The irqGuard MUST be dropped after the spinlock
        let _irq = IrqGuard::new();
        let mut guard = self.lock_checked();
        f(&mut *guard)
    }

    fn lock_checked(&self) -> SpinlockGuard<'_, T> {
        for _ in 0..SPIN_LIMIT {
            if let Some(g) = self.inner.try_lock() {
                return g;
            }
            core::hint::spin_loop();
        }
        panic!("IrqLock still held after {SPIN_LIMIT} spins (deadlock or re-entrancy)");
    }
}

pub struct RawIrqSpinlock {
    locked: AtomicBool,
    saved_daif: AtomicU64,
}

unsafe impl lock_api::RawMutex for RawIrqSpinlock {
    const INIT: Self = RawIrqSpinlock {
        locked: AtomicBool::new(false),
        saved_daif: AtomicU64::new(0),
    };

    // The guard restores this core's DAIF, so it must be dropped on this core.
    type GuardMarker = lock_api::GuardNoSend;

    fn lock(&self) {
        let daif = mask_irq();
        let mut spins = 0u32;
        while self
            .locked
            .compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            while self.locked.load(Ordering::Relaxed) {
                spins += 1;
                assert!(spins < SPIN_LIMIT, "RawIrqSpinlock deadlock");
                core::hint::spin_loop();
            }
        }
        self.saved_daif.store(daif, Ordering::Relaxed);
    }

    fn try_lock(&self) -> bool {
        let daif = mask_irq();
        if self
            .locked
            .compare_exchange(false, true, Ordering::Acquire, Ordering::Relaxed)
            .is_ok()
        {
            self.saved_daif.store(daif, Ordering::Relaxed);
            true
        } else {
            restore_daif(daif);
            false
        }
    }

    unsafe fn unlock(&self) {
        let daif = self.saved_daif.load(Ordering::Relaxed);
        self.locked.store(false, Ordering::Release);
        restore_daif(daif); // unmask only after the lock is free
    }
}
