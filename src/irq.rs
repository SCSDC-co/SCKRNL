use core::arch::asm;

use crate::{
    exceptions::TrapFrame,
    gic, println, read_sys,
    sched::{self, TICK_HZ},
    write_sys,
};
use aarch64_cpu::{asm::barrier, registers::*};

pub const SGI_PANIC: u32 = 1;

pub fn handle(frame: &mut TrapFrame) -> *mut TrapFrame {
    let iar = read_sys!("S3_0_C12_C12_0");

    let intid = (iar & 0xff_ffff) as u32;

    if intid >= 1020 {
        return frame;
    }

    match intid {
        SGI_PANIC => loop {
            core::hint::spin_loop();
        },

        30 => {
            let period = CNTFRQ_EL0.get() / TICK_HZ;
            let now = CNTPCT_EL0.get();
            let next = (CNTP_CVAL_EL0.get() + period).max(now + period / 2);
            CNTP_CVAL_EL0.set(next);
            barrier::isb(barrier::SY);

            if sched::tick() {
                write_sys!("S3_0_C12_C12_1", intid as u64);
                return sched::switch_on_trap(frame);
            }
        }

        _ => {}
    }

    write_sys!("S3_0_C12_C12_1", intid as u64);

    frame
}
