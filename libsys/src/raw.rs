use core::arch::asm;

use abi::SysError;
pub unsafe fn syscall<const N: u16>(
    a0: u64,
    a1: u64,
    a2: u64,
    a3: u64,
    a4: u64,
    a5: u64,
) -> Result<u64, SysError> {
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
    SysError::check(ret)
}

pub unsafe fn syscall_dyn(
    syscall: u16,
    a0: u64,
    a1: u64,
    a2: u64,
    a3: u64,
    a4: u64,
    a5: u64,
) -> Result<u64, SysError> {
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
    SysError::check(ret)
}
