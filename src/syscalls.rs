use crate::{exceptions::TrapFrame, print, sched};

const DEBUG_WRITE_MAX: usize = 256;

pub fn handle_syscall(id: u64, kernel: bool, frame: &mut TrapFrame) -> Option<*mut TrapFrame> {
    match id {
        0 => Some(sched::switch_on_trap(frame)),
        1 => Some(sched::exit_switch_on_trap(frame)),
        2 => Some(sched::wait_switch_on_trap(frame.x[0] as usize, frame)),
        3 if kernel => Some(sched::wait_for_wake_switch_on_trap(frame)),
        4 if !kernel => Some(debug_write(frame)),
        _ => None,
    }
}

fn debug_write(frame: &mut TrapFrame) -> *mut TrapFrame {
    let ptr = frame.x[0];
    let n = (frame.x[1] as usize).min(DEBUG_WRITE_MAX);

    let mut buf = [0u8; DEBUG_WRITE_MAX];
    let out = &mut buf[..n];

    let res = sched::with_current_space(|space| space.read_bytes(ptr, out)).unwrap();

    match res {
        Ok(()) => {
            match core::str::from_utf8(&buf[..n]) {
                Ok(s) => print!("{s}"),
                Err(_) => print!("<invalid utf-8>"),
            }
            frame.x[0] = n as u64;
        }
        Err(e) => frame.x[0] = e.code(),
    }
    frame as *mut TrapFrame
}
