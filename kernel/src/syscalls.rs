use abi::{
    CHANNEL_MAX_MSG_BYTES, DEBUG_WRITE_MAX, SysError, Syscall,
    handle::{Handle, Rights},
};
use alloc::vec::Vec;

use crate::{
    channel::{ChannelEnd, current_channel},
    exceptions::TrapFrame,
    print,
    process::KernelObject,
    sched::{self, with_current_process},
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Access {
    Shared,
    KernelOnly,
    UserOnly,
}

type Handler = fn(&mut TrapFrame) -> Result<*mut TrapFrame, SysError>;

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

    match handler(frame) {
        Ok(f) => f,
        Err(err) => {
            frame.x[0] = err.to_ret();
            frame
        }
    }
}

fn entry(id: Syscall) -> (Access, Handler) {
    match id {
        Syscall::Yield => (Access::Shared, sys_yield),
        Syscall::Exit => (Access::Shared, sys_exit),
        Syscall::Wait => (Access::Shared, sys_wait),
        Syscall::WaitForWake => (Access::KernelOnly, sys_wait_for_wake),
        Syscall::DebugWrite => (Access::UserOnly, debug_write),
        Syscall::HandleDuplicate => (Access::UserOnly, sys_duplicate_handle),
        Syscall::HandleClose => (Access::UserOnly, sys_close_handle),
        Syscall::ChannelCreate => (Access::UserOnly, sys_channel_create),
        Syscall::ChannelSend => (Access::UserOnly, sys_channel_send),
        Syscall::ChannelReceive => (Access::UserOnly, sys_channel_receive),
    }
}

fn sys_yield(frame: &mut TrapFrame) -> Result<*mut TrapFrame, SysError> {
    frame.x[0] = 0;
    Ok(sched::switch_on_trap(frame))
}

fn sys_exit(frame: &mut TrapFrame) -> Result<*mut TrapFrame, SysError> {
    frame.x[0] = 0;
    Ok(sched::exit_switch_on_trap(frame))
}

fn sys_wait_for_wake(frame: &mut TrapFrame) -> Result<*mut TrapFrame, SysError> {
    frame.x[0] = 0;
    Ok(sched::wait_for_wake_switch_on_trap(frame))
}

fn sys_wait(frame: &mut TrapFrame) -> Result<*mut TrapFrame, SysError> {
    let ms = frame.x[0] as usize;
    frame.x[0] = 0;
    Ok(sched::wait_switch_on_trap(ms, frame))
}

fn debug_write(frame: &mut TrapFrame) -> Result<*mut TrapFrame, SysError> {
    let ptr = frame.x[0];
    let n = (frame.x[1] as usize).min(DEBUG_WRITE_MAX);

    let mut buf = [0u8; DEBUG_WRITE_MAX];
    let out = &mut buf[..n];

    sched::with_current_process(|proc| proc.with_space(|space| space.read_bytes(ptr, out)))
        .unwrap()?;

    match core::str::from_utf8(&buf[..n]) {
        Ok(s) => print!("{s}"),
        Err(_) => print!("<invalid utf-8>"),
    }
    frame.x[0] = n as u64;

    Ok(frame as *mut TrapFrame)
}

fn sys_duplicate_handle(frame: &mut TrapFrame) -> Result<*mut TrapFrame, SysError> {
    let handle = u32::try_from(frame.x[0]).map_err(|_| SysError::BadHandle)?;
    let rights = u32::try_from(frame.x[1]).map_err(|_| SysError::BadArguments)?;

    let handle = Handle::from_raw(handle);
    let rights = Rights::from_bits(rights).ok_or(SysError::BadArguments)?;

    let new = sched::with_current_process(|proc| {
        proc.with_handle_table(|table| table.duplicate(handle, rights))
    })
    .unwrap()?;

    frame.x[0] = new.raw() as u64;
    Ok(frame)
}

fn sys_close_handle(frame: &mut TrapFrame) -> Result<*mut TrapFrame, SysError> {
    let handle = u32::try_from(frame.x[0]).map_err(|_| SysError::BadHandle)?;

    let handle = Handle::from_raw(handle);

    sched::with_current_process(|proc| proc.with_handle_table(|table| table.remove(handle)))
        .unwrap()?;

    frame.x[0] = 0;

    Ok(frame)
}

fn sys_channel_create(frame: &mut TrapFrame) -> Result<*mut TrapFrame, SysError> {
    let bits = u32::try_from(frame.x[0]).map_err(|_| SysError::BadArguments)?;
    let rights_a = Rights::from_bits(bits).ok_or(SysError::BadArguments)?;

    let bits = u32::try_from(frame.x[1]).map_err(|_| SysError::BadArguments)?;
    let rights_b = Rights::from_bits(bits).ok_or(SysError::BadArguments)?;

    let (a, b) = ChannelEnd::new_pair();

    let (ha, hb) = sched::with_current_process(|proc| {
        proc.with_handle_table(|table| {
            let ha = table.insert(KernelObject::Channel(a), rights_a)?;
            match table.insert(KernelObject::Channel(b), rights_b) {
                Ok(hb) => Ok((ha, hb)),
                Err(e) => {
                    let _ = table.remove(ha);
                    Err(e)
                }
            }
        })
    })
    .expect("user thread without a process")?;

    frame.x[0] = ha.raw() as u64 | ((hb.raw() as u64) << 32);

    Ok(frame)
}

fn sys_channel_send(frame: &mut TrapFrame) -> Result<*mut TrapFrame, SysError> {
    let len = frame.x[2] as usize;
    if len > CHANNEL_MAX_MSG_BYTES {
        return Err(SysError::BadArguments);
    }

    let end = current_channel(frame.x[0], Rights::WRITE)?;

    let mut data = Vec::new();

    data.try_reserve_exact(len)
        .map_err(|_| SysError::OutOfMemory)?;

    data.resize(len, 0);

    sched::with_current_process(|proc| {
        proc.with_space(|space| space.read_bytes(frame.x[1], &mut data))
    })
    .expect("user thread without a process")?;

    end.send(data)?;

    frame.x[0] = 0;

    Ok(frame)
}

fn sys_channel_receive(frame: &mut TrapFrame) -> Result<*mut TrapFrame, SysError> {
    let len = (frame.x[2] as usize).min(CHANNEL_MAX_MSG_BYTES);
    let va = frame.x[1];

    let end = current_channel(frame.x[0], Rights::READ)?;

    with_current_process(|p| p.with_space(|s| s.check_writable(va, len)))
        .expect("user thread without process")?;

    let msg = end.recv(len)?;

    with_current_process(|p| p.with_space(|s| s.write_bytes(va, msg.as_slice())))
        .expect("user thread without a process")?;

    frame.x[0] = msg.len() as u64;

    Ok(frame)
}
