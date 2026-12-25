#![no_std]

use core::arch::asm;

use abi::{DEBUG_WRITE_MAX, SysError, Syscall};

pub unsafe fn syscall<const N: u16>(a0: u64, a1: u64, a2: u64, a3: u64, a4: u64, a5: u64) -> u64 {
    let ret: u64;
    unsafe {
        asm!("svc #{n}",
            n = const N,
            inlateout("x0") a0 => ret,
            in("x1") a1,
            in("x2") a2,
            in("x3") a3,
            in("x4") a4,
            in("x5") a5,
            options(nostack)
        )
    }
    ret
}

pub unsafe fn syscall_dyn(
    syscall: u16,
    a0: u64,
    a1: u64,
    a2: u64,
    a3: u64,
    a4: u64,
    a5: u64,
) -> u64 {
    let ret: u64;
    unsafe {
        asm!("svc #0xFFFF",
            inlateout("x0") a0 => ret,
            in("x1") a1,
            in("x2") a2,
            in("x3") a3,
            in("x4") a4,
            in("x5") a5,
            in("x8") syscall as u64,
            options(nostack)
        )
    }
    ret
}

pub fn yield_proc() {
    unsafe {
        syscall::<{ Syscall::Yield as u16 }>(0, 0, 0, 0, 0, 0);
    }
}

pub fn exit() {
    unsafe {
        syscall::<{ Syscall::Exit as u16 }>(0, 0, 0, 0, 0, 0);
    }
}

pub fn wait(ms: u64) {
    unsafe {
        syscall::<{ Syscall::Wait as u16 }>(ms, 0, 0, 0, 0, 0);
    }
}

pub fn wait_for_wake() {
    unsafe {
        syscall::<{ Syscall::WaitForWake as u16 }>(0, 0, 0, 0, 0, 0);
    }
}

pub fn debug_write(mut s: &str) -> Result<(), SysError> {
    while !s.is_empty() {
        let mut n = s.len().min(DEBUG_WRITE_MAX);
        while !s.is_char_boundary(n) {
            n -= 1;
        }
        let (chunk, rest) = s.split_at(n);

        let ret = unsafe {
            syscall::<{ Syscall::DebugWrite as u16 }>(
                chunk.as_ptr() as u64,
                chunk.len() as u64,
                0,
                0,
                0,
                0,
            )
        };
        SysError::check(ret)?;
        s = rest;
    }
    Ok(())
}
