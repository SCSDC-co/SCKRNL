#![no_std]

use core::{
    arch::asm,
    panic::PanicInfo,
    sync::atomic::{AtomicBool, Ordering},
};

use abi::{
    DEBUG_WRITE_MAX, SysError, Syscall,
    handle::{self, Handle, Rights},
};

pub mod raw;
pub mod write;

static PANICKING: AtomicBool = AtomicBool::new(false);

#[macro_export]
macro_rules! entry {
    ($main:path) => {
        #[unsafe(no_mangle)]
        #[unsafe(link_section = ".text.start")]
        pub extern "C" fn _start(arg: u64) -> ! {
            let main: fn(u64) = $main;
            main(arg);
            $crate::exit()
        }
    };
}

pub fn yield_proc() {
    unsafe {
        #[allow(unused_must_use)]
        raw::syscall::<{ Syscall::Yield as u16 }>(0, 0, 0, 0, 0, 0);
    }
}

pub fn exit() -> ! {
    unsafe { asm!("svc #{n}", "b .", n = const Syscall::Exit as u16, options(noreturn)) }
}

pub fn wait(ms: u64) {
    unsafe {
        #[allow(unused_must_use)]
        raw::syscall::<{ Syscall::Wait as u16 }>(ms, 0, 0, 0, 0, 0);
    }
}

pub fn debug_write(mut s: &str) -> Result<(), SysError> {
    while !s.is_empty() {
        let mut n = s.len().min(DEBUG_WRITE_MAX);
        while !s.is_char_boundary(n) {
            n -= 1;
        }
        let (chunk, rest) = s.split_at(n);

        unsafe {
            raw::syscall::<{ Syscall::DebugWrite as u16 }>(
                chunk.as_ptr() as u64,
                chunk.len() as u64,
                0,
                0,
                0,
                0,
            )
        }
        .map(|_| ())?;

        s = rest;
    }
    Ok(())
}

pub fn duplicate_handle(handle: Handle, new_rights: Rights) -> Result<Handle, SysError> {
    let handle = unsafe {
        raw::syscall::<{ Syscall::HandleDuplicate as u16 }>(
            handle.raw() as u64,
            new_rights.bits() as u64,
            0,
            0,
            0,
            0,
        )?
    };

    Ok(Handle::from_raw(handle as u32))
}

pub fn close_handle(handle: Handle) -> Result<(), SysError> {
    unsafe {
        raw::syscall::<{ Syscall::HandleClose as u16 }>(handle.raw() as u64, 0, 0, 0, 0, 0)?;
    }

    Ok(())
}

#[cfg(feature = "panic_handler")]
#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    if !PANICKING.swap(true, Ordering::AcqRel) {
        println!("USERSPACE CRASH!\nInfo: {info}");
    }

    exit()
}
