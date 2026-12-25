use abi::{DEBUG_WRITE_MAX, SysError, Syscall};

use crate::{exceptions::TrapFrame, print, sched};

pub fn handle_syscall(
    id: u64,
    kernel: bool,
    frame: &mut TrapFrame,
) -> Result<*mut TrapFrame, SysError> {
    let call = Syscall::from_u64(id)?;

    match call {
        Syscall::Yield => Ok(sched::switch_on_trap(frame)),
        Syscall::Exit => Ok(sched::exit_switch_on_trap(frame)),
        Syscall::Wait => Ok(sched::wait_switch_on_trap(frame.x[0] as usize, frame)),
        Syscall::WaitForWake if kernel => Ok(sched::wait_for_wake_switch_on_trap(frame)),
        Syscall::DebugWrite if !kernel => debug_write(frame),
        _ => Err(SysError::UnknownSyscall),
    }
}

fn debug_write(frame: &mut TrapFrame) -> Result<*mut TrapFrame, SysError> {
    let ptr = frame.x[0];
    let n = (frame.x[1] as usize).min(DEBUG_WRITE_MAX);

    let mut buf = [0u8; DEBUG_WRITE_MAX];
    let out = &mut buf[..n];

    sched::with_current_space(|space| space.read_bytes(ptr, out)).unwrap()?;

    match core::str::from_utf8(&buf[..n]) {
        Ok(s) => print!("{s}"),
        Err(_) => print!("<invalid utf-8>"),
    }
    frame.x[0] = n as u64;

    Ok(frame as *mut TrapFrame)
}
