use core::ptr::read_volatile;

use aarch64_cpu::registers::{MPIDR_EL1, Read};
use fdt::Fdt;

use crate::frame_allocator::phys_to_virt;

const GICR_TYPER: usize = 8;
const GICR_WAKER: usize = 0x14;
const GICD_CTLR: usize = 0x0;
const CTLR_ENABLE_G1: u32 = 1 << 0;
const CTLR_ENABLE_G1A: u32 = 1 << 1;
const CTLR_ARE_NS: u32 = 1 << 4;
const CTLR_RWP: u32 = 1 << 31;

pub enum GicSetupError {
    TimerNotFound,
    TimerInterruptsNotFound,
}

pub fn get_nstimer(fdt: &Fdt) -> Result<(u32, u32), GicSetupError> {
    let node = match fdt.find_compatible(&["arm,armv8-timer"]) {
        Some(n) => n,
        None => return Err(GicSetupError::TimerNotFound),
    };

    let interrupts = match node.property("interrupts") {
        Some(i) => i,
        None => return Err(GicSetupError::TimerInterruptsNotFound),
    };

    let offset = 3 * 4;

    let cells = &interrupts.value[offset..offset + 12];

    let irq_type = u32::from_be_bytes(cells[0..4].try_into().unwrap());
    let irq_num = u32::from_be_bytes(cells[4..8].try_into().unwrap());
    let flags = u32::from_be_bytes(cells[8..12].try_into().unwrap());

    let intid = if irq_type == 1 {
        irq_num + 16
    } else if irq_type == 0 {
        irq_num + 32
    } else {
        irq_num
    };

    Ok((intid, flags))
}

unsafe fn enable_distributor_group1(gicd: usize) {
    unsafe {
        let ctlr = phys_to_virt((gicd + GICD_CTLR) as u64) as *mut u32;

        ctlr.write_volatile(ctlr.read_volatile() | CTLR_ARE_NS | CTLR_ENABLE_G1A | CTLR_ENABLE_G1);

        let mut timeout = 1_000_000;
        while ctlr.read_volatile() & CTLR_RWP != 0 {
            if timeout == 0 {
                panic!("GICD_CTLR write did not complete");
            }
            timeout -= 1;
            core::hint::spin_loop();
        }
    }
}

fn mpidr_affinity(mpidr: u64) -> u32 {
    let aff3 = ((mpidr >> 32) & 0xff) as u32;
    let aff2 = ((mpidr >> 16) & 0xff) as u32;
    let aff1 = ((mpidr >> 8) & 0xff) as u32;
    let aff0 = (mpidr & 0xff) as u32;

    (aff3 << 24) | (aff2 << 16) | (aff1 << 8) | aff0
}

unsafe fn find_redistributor(base: usize, size: usize, mpidr: u64) -> Option<usize> {
    let target_affinity = mpidr_affinity(mpidr);

    let mut offset = 0;

    while offset + GICR_TYPER + 8 <= size {
        let typer = unsafe {
            read_volatile(phys_to_virt((base + offset + GICR_TYPER) as u64) as *const u64)
        };

        let affinity = (typer >> 32) as u32;
        let last = (typer & (1 << 4)) != 0;

        if affinity == target_affinity {
            return Some(base + offset);
        }

        if last {
            break;
        }

        offset += if typer & (1 << 1) != 0 {
            0x40000
        } else {
            0x20000
        };
    }

    None
}

unsafe fn wake_redistributor(redistributor: usize) {
    unsafe {
        let mut timeout = 1000000;
        let waker = phys_to_virt((redistributor + GICR_WAKER) as u64) as *mut u32;

        let mut value = waker.read_volatile();
        value &= !(1 << 1);

        waker.write_volatile(value);

        while waker.read_volatile() & (1 << 2) != 0 {
            if timeout == 0 {
                panic!("GIC Redistributor did not wake up");
            }

            timeout -= 1;
            core::hint::spin_loop();
        }
    }
}

pub fn init_gic(fdt: &Fdt) -> (u64, u64) {
    let gic = fdt
        .find_compatible(&["arm,gic-v3"])
        .expect("No GIC node found");

    let disabled = gic
        .property("status")
        .and_then(|p| p.as_str())
        .is_some_and(|s| s != "okay" && s != "ok");

    if disabled {
        panic!("GIC Is disabled");
    }

    let mut regions = gic.reg().expect("Could not get regions from GIC node");

    let gicd = regions.next().expect("Could not get GICD");
    let gicr = regions.next().expect("Could not get GICR");

    drop(regions);

    let gicr_size = gicr.size.expect("GICR has no size");

    let redistributor = unsafe {
        find_redistributor(gicr.starting_address as usize, gicr_size, MPIDR_EL1.get())
            .expect("Could not find redistributor")
    };

    unsafe {
        enable_distributor_group1(gicd.starting_address as usize);
        wake_redistributor(redistributor);
    }

    (redistributor as u64, gicd.starting_address as u64)
}

#[allow(dead_code)]
pub fn enable_interrupts() {
    unsafe {
        core::arch::asm!("msr S3_0_C12_C12_7, {}", in(reg) 1u64, options(nostack)); // ICC_IGRPEN1_EL1
        core::arch::asm!("isb", options(nostack));
    }
}

#[allow(dead_code)]
pub fn mask_interrupts() {
    unsafe {
        core::arch::asm!("msr S3_0_C12_C12_7, {}", in(reg) 0u64, options(nostack)); // ICC_IGRPEN1_EL1
        core::arch::asm!("isb", options(nostack));
    }
}
