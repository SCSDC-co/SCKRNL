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
        pub extern "C" fn _start(arg0: u64, arg1: u64) -> ! {
            let main: fn(u64, u64) = $main;
            main(arg0, arg1);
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

pub fn channel_create(rights_a: Rights, rights_b: Rights) -> Result<(Handle, Handle), SysError> {
    let bits_a = rights_a.bits();
    let bits_b = rights_b.bits();

    let result = unsafe {
        raw::syscall::<{ Syscall::ChannelCreate as u16 }>(bits_a as u64, bits_b as u64, 0, 0, 0, 0)?
    };

    let ha = Handle::from_raw(result as u32);
    let hb = Handle::from_raw((result >> 32) as u32);

    Ok((ha, hb))
}

pub fn channel_send(handle: Handle, data: &[u8]) -> Result<(), SysError> {
    unsafe {
        raw::syscall::<{ Syscall::ChannelSend as u16 }>(
            handle.raw() as u64,
            data.as_ptr() as u64,
            data.len() as u64,
            0,
            0,
            0,
        )?;
    }
    Ok(())
}

pub fn channel_receive(handle: Handle, buf: &mut [u8]) -> Result<usize, SysError> {
    let copied = unsafe {
        raw::syscall::<{ Syscall::ChannelReceive as u16 }>(
            handle.raw() as u64,
            buf.as_mut_ptr() as u64,
            buf.len() as u64,
            0,
            0,
            0,
        )?
    };

    Ok(copied as usize)
}

#[cfg_attr(feature = "panic_handler", panic_handler)]
#[cfg(feature = "panic_handler")]
fn panic(info: &PanicInfo) -> ! {
    if !PANICKING.swap(true, Ordering::AcqRel) {
        println!("USERSPACE CRASH!\nInfo: {info}");
    }

    exit()
}
