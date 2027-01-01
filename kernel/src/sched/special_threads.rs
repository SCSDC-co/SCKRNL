use core::arch::asm;

use crate::sched::wait_for_wake;

pub extern "C" fn reaper(_: u64, _: u64) {
    wait_for_wake();
    loop {
        super::reap_all();
        wait_for_wake();
    }
}

pub extern "C" fn idle(_: u64, _: u64) -> ! {
    loop {
        unsafe { asm!("msr daifclr, #2", options(nostack, preserves_flags)) };
        aarch64_cpu::asm::wfi();
    }
}
