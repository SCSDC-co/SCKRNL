use abi::{DEBUG_WRITE_MAX, SysError, Syscall};

use crate::{exceptions::TrapFrame, print, sched};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Access {
    Shared,
    KernelOnly,
    UserOnly,
}

type Handler = fn(&mut TrapFrame) -> *mut TrapFrame;

pub fn handle_syscall(id: u64, kernel: bool, frame: &mut TrapFrame) -> *mut TrapFrame {
    let call = match Syscall::from_u64(id) {
        Ok(s) => s,
        Err(err) => {
            frame.x[0] = err.to_ret();
            return frame;
        }
    };

    let (access, handler) = entry(call);

    if (access == Access::UserOnly && kernel) || (access == Access::KernelOnly && !kernel) {
        frame.x[0] = SysError::UnauthorizedSyscall.to_ret();
        return frame;
    }

    handler(frame)
}

fn entry(id: Syscall) -> (Access, Handler) {
    match id {
        Syscall::Yield => (Access::Shared, sys_yield),
        Syscall::Exit => (Access::Shared, sys_exit),
        Syscall::Wait => (Access::Shared, sys_wait),
        Syscall::WaitForWake => (Access::KernelOnly, sys_wait_for_wake),
        Syscall::DebugWrite => (Access::UserOnly, debug_write),
    }
}

fn sys_yield(frame: &mut TrapFrame) -> *mut TrapFrame {
    frame.x[0] = 0;
    sched::switch_on_trap(frame)
}

fn sys_exit(frame: &mut TrapFrame) -> *mut TrapFrame {
    frame.x[0] = 0;
    sched::exit_switch_on_trap(frame)
}

fn sys_wait_for_wake(frame: &mut TrapFrame) -> *mut TrapFrame {
    frame.x[0] = 0;
    sched::wait_for_wake_switch_on_trap(frame)
}

fn sys_wait(frame: &mut TrapFrame) -> *mut TrapFrame {
    let ms = frame.x[0] as usize;
    frame.x[0] = 0;
    sched::wait_switch_on_trap(ms, frame)
}

fn debug_write(frame: &mut TrapFrame) -> *mut TrapFrame {
    let ptr = frame.x[0];
    let n = (frame.x[1] as usize).min(DEBUG_WRITE_MAX);

    let mut buf = [0u8; DEBUG_WRITE_MAX];
    let out = &mut buf[..n];

    let result = sched::with_current_space(|space| space.read_bytes(ptr, out)).unwrap();

    if result.is_err() {
        frame.x[0] = result.unwrap_err().to_ret();
        return frame as *mut TrapFrame;
    }

    match core::str::from_utf8(&buf[..n]) {
        Ok(s) => print!("{s}"),
        Err(_) => print!("<invalid utf-8>"),
    }
    frame.x[0] = n as u64;

    frame as *mut TrapFrame
}
