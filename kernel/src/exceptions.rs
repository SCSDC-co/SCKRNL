use core::arch::global_asm;
use core::mem::{offset_of, size_of};
use core::sync::atomic::{AtomicBool, Ordering};

use crate::cpu::with_cpu;
use crate::sched;
use crate::{println, sched::finish_switch, semihost_exit, syscalls};

global_asm!(include_str!("vectors.s"), handler = sym handle_exception, finish_switch = sym finish_switch);

#[repr(C)]
#[derive(Clone)]
pub struct TrapFrame {
    pub x: [u64; 31],
    pub elr: u64,
    pub spsr: u64,
    pub esr: u64,
    pub far: u64,
    pub el0_sp: u64,
    pub tpidr_el0: u64,
    _pad: u64,
}

impl TrapFrame {
    pub fn new(start_address: u64, arg: u64, exit_address: u64) -> TrapFrame {
        let mut regs: [u64; 31] = [0; 31];

        regs[0] = arg;
        regs[30] = exit_address;

        TrapFrame {
            x: regs,
            elr: start_address,
            spsr: 5 | (1 << 22),
            esr: 0,
            far: 0,
            el0_sp: 0,
            tpidr_el0: 0,
            _pad: 0,
        }
    }

    pub fn new_user(entry: u64, el0_sp: u64, arg: u64) -> TrapFrame {
        let mut regs = [0u64; 31];
        regs[0] = arg;

        TrapFrame {
            x: regs,
            elr: entry,
            spsr: 0,
            esr: 0,
            far: 0,
            el0_sp,
            tpidr_el0: 0,
            _pad: 0,
        }
    }
}

const _: () = {
    assert!(size_of::<TrapFrame>() == 304);
    assert!(offset_of!(TrapFrame, elr) == 248);
    assert!(offset_of!(TrapFrame, far) == 272);
    assert!(offset_of!(TrapFrame, spsr) == 256);
    assert!(offset_of!(TrapFrame, esr) == 264);
};

static IN_HANDLER: AtomicBool = AtomicBool::new(false);

extern "C" fn handle_exception(frame: &mut TrapFrame, index: u64) -> *mut TrapFrame {
    let mut failed_syscall = false;
    let ec = (frame.esr >> 26) & 0x3F;
    let syscall_id = {
        let immediate = frame.esr & 0xFFFF;

        if immediate != 0xFFFF {
            immediate
        } else {
            frame.x[8]
        }
    };

    let from_user = frame.spsr & 0xf == 0;

    if index == 5 || index == 9 {
        return crate::irq::handle(frame);
    }

    if (ec == 0x11 || ec == 0x15) && (index == 4 || index == 8) {
        if let Some(ret) = syscalls::handle_syscall(syscall_id, !from_user, frame) {
            return ret;
        }

        failed_syscall = true;
    }

    if from_user && index == 8 && ec != 0x15 {
        let tid = with_cpu(|c| c.current.get());
        println!(
            "[user fault] thread {:?}: esr={:#x} far={:#x} elr={:#x}",
            tid.unwrap(),
            frame.esr,
            frame.far,
            frame.elr
        );
        if failed_syscall {
            println!("[user fault] unknown/unauthorized syscall id: {syscall_id}");
        }
        return sched::exit_switch_on_trap(frame);
    }

    let source = index / 4;
    let kind = index % 4;

    #[cfg(feature = "fault-tests")]
    if frame.esr & 0xFFFF == 0xDEAD && frame.x[0] == 0xF055F055F055F055 {
        println!("\nBRK Exception test, returning to kernel...\n");
        frame.elr += 4;
        return frame as *mut TrapFrame;
    }

    #[cfg(feature = "mmu-tests")]
    {
        use crate::cpu::{self, FaultKind};

        let ec = (frame.esr >> 26) & 0x3f;
        let dfsc = frame.esr & 0x3f;
        if ec == 0x25
            && let Some(kind) = FaultKind::from_dfsc(dfsc)
            && cpu::take_expected_fault(kind, frame.far)
        {
            println!("Planned Excpetion.\nESR: {:#018x}", frame.esr);
            frame.elr += 4;
            return frame as *mut TrapFrame;
        }
    }

    if IN_HANDLER.swap(true, Ordering::AcqRel) {
        loop {
            semihost_exit(2)
        }
    }

    println!("\nCPU EXCEPTION");
    println!(
        "Caused by: {} - {}",
        vector_source(source),
        vector_kind(kind)
    );
    println!("\nSPECIAL REGISTER DUMP:");
    println!("SPSR: {:#018x}", frame.spsr);
    println!("ESR:  {:#018x}", frame.esr);
    println!("FAR:  {:#018x}", frame.far);
    println!("ELR:  {:#018x}", frame.elr);
    println!("\nGENERAL REGISTER DUMP:");
    for (reg, contents) in frame.x.chunks(2).enumerate() {
        if contents.len() == 2 {
            println!(
                "x{:<2}: {:#018x}     x{:<2}: {:#018x}",
                reg * 2,
                contents[0],
                reg * 2 + 1,
                contents[1]
            )
        } else {
            println!("x{:<2}: {:#018x}", reg * 2, contents[0]);
        }
    }

    if failed_syscall {
        println!("Additional information: Unknown syscall id: {syscall_id}");
    }

    IN_HANDLER.store(false, Ordering::Release);

    semihost_exit(2)
}

fn vector_source(source: u64) -> &'static str {
    match source {
        0 => "Current EL SP0",
        1 => "Current EL SPx",
        2 => "Lower EL AArch64",
        3 => "Lower EL AArch32",
        _ => "Unknown source",
    }
}

fn vector_kind(kind: u64) -> &'static str {
    match kind {
        0 => "Synchronous",
        1 => "IRQ",
        2 => "FIQ",
        _ => "SError",
    }
}
