use core::fmt::{self, Write};
use core::sync::atomic::{AtomicUsize, Ordering};

use spinning_top::Spinlock;

use crate::layout::PhysAddr;
use crate::sync::IrqGuard;

// Used until the DTB has been parsed
const DEFAULT_UART_BASE: usize = 0x0900_0000;
static UART_BASE: AtomicUsize = AtomicUsize::new(DEFAULT_UART_BASE);

// Serializes console access across CPU cores
static CONSOLE_LOCK: Spinlock<()> = Spinlock::new(());

pub fn set_base(base: usize) {
    UART_BASE.store(base, Ordering::Relaxed);
}

pub fn get_base() -> usize {
    UART_BASE.load(Ordering::Relaxed)
}

pub struct Uart;

unsafe fn putc(base: *mut u32, c: u8) {
    unsafe {
        let fr = base.byte_add(0x18);
        while fr.read_volatile() & (1 << 5) != 0 {}
        base.write_volatile(c as u32);
    }
}

impl Write for Uart {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let base = PhysAddr(UART_BASE.load(Ordering::Relaxed) as u64).to_virt::<u32>();

        for b in s.bytes() {
            unsafe {
                if b == b'\n' {
                    putc(base, b'\r');
                }
                putc(base, b);
            }
        }

        Ok(())
    }
}

#[doc(hidden)]
pub fn _print(args: fmt::Arguments) {
    let _irq_guard = IrqGuard::new();
    let _lock = CONSOLE_LOCK.lock();

    let _ = Uart.write_fmt(args);
}

#[macro_export]
macro_rules! print {
    ($($arg:tt)*) => {
        $crate::console::_print(::core::format_args!($($arg)*))
    };
}

#[macro_export]
macro_rules! println {
    () => {
        $crate::print!("\n")
    };
    ($($arg:tt)*) => {
        $crate::console::_print(
            ::core::format_args!("{}\n", ::core::format_args!($($arg)*))
        )
    };
}
