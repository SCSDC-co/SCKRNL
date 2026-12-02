use core::{arch::asm, cell::UnsafeCell};

pub struct IrqLock<T> {
    inner: UnsafeCell<T>,
}

// SAFETY: single CPU. Every access goes through `with`, which masks IRQs for
// its whole duration, so nothing can run concurrently with the closure.
unsafe impl<T: Send> Sync for IrqLock<T> {}

impl<T> IrqLock<T> {
    pub const fn new(v: T) -> Self {
        IrqLock {
            inner: UnsafeCell::new(v),
        }
    }

    pub fn with<R>(&self, f: impl FnOnce(&mut T) -> R) -> R {
        let _guard = IrqGuard::new();
        f(unsafe { &mut *self.inner.get() })
    }
}

pub struct IrqGuard(u64);
impl IrqGuard {
    pub fn new() -> Self {
        let daif: u64;
        unsafe {
            asm!("mrs {}, daif", out(reg) daif, options(nomem, nostack));
            asm!("msr daifset, #2", options(nostack)); // mask IRQ only
        }
        IrqGuard(daif)
    }
}
impl Drop for IrqGuard {
    fn drop(&mut self) {
        unsafe { asm!("msr daif, {}", in(reg) self.0, options(nostack)) };
    }
}
