use crate::{exceptions::TrapFrame, sched};

pub fn handle_syscall(id: u64, frame: &mut TrapFrame) -> Option<*mut TrapFrame> {
    match id {
        0 => Some(sched::switch_on_trap(frame)),
        1 => Some(sched::exit_switch_on_trap(frame)),
        2 => Some(sched::wait_switch_on_trap(frame.x[0] as usize, frame)),
        3 => Some(sched::wait_for_wake_switch_on_trap(frame)),
        _ => None,
    }
}
