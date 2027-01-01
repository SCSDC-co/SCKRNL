use aarch64_cpu::asm::barrier;
use aarch64_cpu::registers::*;
use abi::{SysError, Syscall};
use alloc::sync::Arc;

use crate::cpu::{PerCpu, with_cpu};
use crate::exceptions::TrapFrame;
use crate::process::Process;
use crate::sync::{IrqGuard, IrqLock};
use crate::thread::{FramePtr, Thread, ThreadState};
use crate::{cpu, gic, mmu, println};

pub mod special_threads;

const MAX_THREADS: usize = 64;

pub const TICK_HZ: u64 = 1000;
pub const SLICE_TICKS: usize = 10;

static SCHED: IrqLock<Sched> = IrqLock::new(Sched::new());

#[derive(Debug)]
pub enum SpawnError {
    OutOfMemory,
    TableFull,
}

pub struct UserSpawnError {
    pub error: SpawnError,
    pub process: Arc<Process>,
}

pub struct Ring<const N: usize> {
    buf: [u8; N],
    head: usize,
    len: usize,
}

impl<const N: usize> Ring<N> {
    pub const fn new() -> Self {
        Ring {
            buf: [0; N],
            head: 0,
            len: 0,
        }
    }

    pub fn push_back(&mut self, t: usize) {
        assert!(self.len < N, "ready ring overflow");
        self.buf[(self.head + self.len) % N] = t as u8;
        self.len += 1;
    }

    pub fn pop_front(&mut self) -> Option<usize> {
        if self.len == 0 {
            return None;
        }
        let t = self.buf[self.head] as usize;
        self.head = (self.head + 1) % N;
        self.len -= 1;
        Some(t)
    }
}

struct Sched {
    threads: [Option<Thread>; MAX_THREADS],
    ready: Ring<MAX_THREADS>,
    dead: Ring<MAX_THREADS>,
    reaper: usize,
}

impl Sched {
    pub const fn new() -> Self {
        Sched {
            threads: [const { None }; MAX_THREADS],
            ready: Ring::new(),
            dead: Ring::new(),
            reaper: 0,
        }
    }

    fn init_idle(&mut self, cpu: &PerCpu) {
        let slot = self
            .threads
            .iter()
            .position(|t| t.is_none())
            .expect("no free thread slot for the idle thread");
        let mut boot = Thread::boot();

        boot.id = slot;
        self.threads[slot] = Some(boot);

        cpu.idle.set(Some(slot));
        cpu.current.set(Some(slot));
    }

    pub fn init(&mut self) {
        assert!(self.threads[0].is_none(), "scheduler initialized twice");

        with_cpu(|cpu| {
            self.init_idle(cpu);
        });

        let reaper =
            Thread::new(special_threads::reaper, 0, 0).expect("Could not spawn reaper thread");
        self.reaper = self
            .insert(reaper)
            .expect("Could not insert reaper thread into scheduler");
    }

    pub fn tick(&mut self) -> bool {
        with_cpu(|cpu| {
            for id in 0..self.threads.len() {
                if self.threads[id].is_none() {
                    continue;
                }

                let wake = {
                    let thread = self.threads[id].as_mut().unwrap();

                    let now = CNTPCT_EL0.get();
                    if thread.status == ThreadState::Waiting
                        && matches!(thread.wake_at, Some(t) if now as usize >= t)
                    {
                        thread.wake_at = None;
                        Some(thread.id)
                    } else {
                        None
                    }
                };

                if let Some(thread_id) = wake {
                    self.make_ready(thread_id);
                }
            }

            if cpu.current.get().unwrap() == cpu.idle.get().unwrap() {
                return self.ready.len != 0;
            }

            cpu.remaining_ticks
                .set(cpu.remaining_ticks.get().saturating_sub(1));

            if cpu.remaining_ticks.get() == 0 {
                true
            } else {
                false
            }
        })
    }

    pub fn insert(&mut self, mut thread: Thread) -> Result<usize, Thread> {
        debug_assert_eq!(
            thread.status,
            ThreadState::Ready,
            "Thread is not in Ready state"
        );

        debug_assert!(thread.saved_frame.is_some(), "Saved frame cannot be None");

        let Some(slot) = self.threads.iter().position(|s| s.is_none()) else {
            return Err(thread);
        };

        thread.id = slot;
        self.threads[slot] = Some(thread);
        self.ready.push_back(slot);

        Ok(slot)
    }

    pub fn switch(&mut self, frame: &mut TrapFrame) -> *mut TrapFrame {
        with_cpu(|cpu| {
            let cur = cpu.current.get().unwrap();
            let idle = cpu.idle.get().unwrap();

            let state = self.threads[cur]
                .as_ref()
                .expect("Current thread is None")
                .status;
            if self.ready.len == 0 && state == ThreadState::Running {
                cpu.remaining_ticks.set(SLICE_TICKS);
                return frame as *mut TrapFrame;
            }

            let t = self.threads[cur].as_mut().unwrap();
            t.saved_frame = unsafe { FramePtr::from_raw(frame) };
            if t.status == ThreadState::Running {
                t.status = ThreadState::Ready;
            }
            debug_assert!(
                cpu.prev.get().is_none(),
                "previous switch was never finished"
            );
            cpu.prev.set(Some(cur));

            let next = self.ready.pop_front().unwrap_or(idle);
            let t = self.threads[next].as_mut().expect("New thread is None");
            assert!(!t.on_cpu, "thread {next} is still on another core's stack");
            debug_assert_eq!(
                t.status,
                ThreadState::Ready,
                "New thread status is not Ready"
            );
            t.status = ThreadState::Running;
            t.on_cpu = true;
            let f = t.saved_frame.take().expect("Thread frame is None");

            cpu.current.set(Some(next));
            cpu.remaining_ticks.set(SLICE_TICKS);
            f.as_ptr()
        })
    }

    pub fn finish_switch(&mut self, cpu: &PerCpu) {
        let cur = cpu.current.get().unwrap();
        match self.threads[cur].as_ref().unwrap().process.as_ref() {
            Some(proc) => proc.with_space(|space| space.activate()),
            None => mmu::activate_empty_ttbr0(),
        }

        let Some(prev) = cpu.prev.take() else { return };
        let idle = cpu.idle.get().unwrap();
        let t = self.threads[prev].as_mut().expect("prev thread vanished");
        t.on_cpu = false;
        match t.status {
            ThreadState::Ready if prev != idle => self.ready.push_back(prev),
            ThreadState::Dead => {
                self.dead.push_back(prev);
                self.wake_reaper();
            }
            _ => {}
        }
    }

    fn make_ready(&mut self, id: usize) {
        let t = self.threads[id].as_mut().unwrap();
        t.status = ThreadState::Ready;
        if !t.on_cpu {
            self.ready.push_back(id);
        }
    }

    fn take_dead(&mut self) -> Option<Thread> {
        with_cpu(|cpu| {
            let t = self.dead.pop_front()?;
            debug_assert_ne!(t, cpu.current.get().unwrap(), "reaping the running thread");
            let thread = self.threads[t]
                .take()
                .expect("dead ring names an empty slot");
            debug_assert_eq!(thread.status, ThreadState::Dead);
            Some(thread)
        })
    }

    fn wait_and_switch(&mut self, time: usize, frame: &mut TrapFrame) -> *mut TrapFrame {
        let m = IrqGuard::new();
        let cpu = cpu::this_cpu(&m);

        let current = self.threads[cpu.current.get().unwrap()]
            .as_mut()
            .expect("Current thread is None");

        current.status = ThreadState::Waiting;

        let ticks = time.saturating_mul(CNTFRQ_EL0.get() as usize) / 1000;
        current.wake_at = Some(CNTPCT_EL0.get() as usize + ticks);

        self.switch(frame)
    }

    fn wait_for_wake_and_switch(&mut self, frame: &mut TrapFrame) -> *mut TrapFrame {
        let m = IrqGuard::new();
        let cpu = cpu::this_cpu(&m);

        let cur = self.threads[cpu.current.get().unwrap()]
            .as_mut()
            .expect("Current thread is None");
        if cur.wake_pending {
            cur.wake_pending = false;
            return frame;
        }
        cur.status = ThreadState::Waiting;
        cur.wake_at = None;
        self.switch(frame)
    }

    #[allow(dead_code)]
    fn wake_thread(&mut self, id: usize) {
        let action = {
            let t = self.threads[id]
                .as_mut()
                .expect("Target thread could not be found");

            match (t.status, t.wake_at) {
                (ThreadState::Waiting, None) => Some(t.id),
                (ThreadState::Waiting, Some(_)) => None,
                _ => {
                    t.wake_pending = true;
                    None
                }
            }
        };

        if let Some(thread_id) = action {
            self.make_ready(thread_id);
        }
    }

    fn wake_reaper(&mut self) {
        if let Some(t) = self.threads[self.reaper].as_ref()
            && t.status == ThreadState::Waiting
            && t.wake_at.is_none()
        {
            self.make_ready(t.id);
        }
    }

    fn kill_current(&mut self) {
        let m = IrqGuard::new();
        let cpu = cpu::this_cpu(&m);

        assert_ne!(
            cpu.current.get().unwrap(),
            cpu.idle.get().unwrap(),
            "Idle thread cannot be killed"
        );
        let target_thread = self.threads[cpu.current.get().unwrap()]
            .as_mut()
            .expect("New thread is None");

        target_thread.status = ThreadState::Dead;
    }
}

pub fn init() {
    SCHED.with(|s| s.init());
}

pub fn timer_setup(timer_intid: u32, gicr: u64) {
    let _guard = IrqGuard::new();
    let period = CNTFRQ_EL0.get() / TICK_HZ;
    CNTP_CVAL_EL0.set(CNTPCT_EL0.get() + period);
    barrier::isb(barrier::SY);

    unsafe {
        gic::enable_intid(gicr, timer_intid);
    }
}

pub fn timer_enable() {
    CNTP_CTL_EL0.write(CNTP_CTL_EL0::ENABLE::SET + CNTP_CTL_EL0::IMASK::CLEAR);
    assert_ne!(CNTP_CTL_EL0.get() & 1, 0, "Timer was not enabled");
}

pub fn dump() {
    let snapshot: [Option<(usize, ThreadState)>; MAX_THREADS] =
        SCHED.with(|s| core::array::from_fn(|i| s.threads[i].as_ref().map(|t| (t.id, t.status))));

    for (id, state) in snapshot.into_iter().flatten() {
        println!("Thread id: {id}, State: {state:?}");
    }
}

fn reap_all() -> usize {
    let mut n = 0;
    while let Some(t) = take_dead() {
        t.destroy();
        n += 1;
    }
    n
}

fn try_spawn(entry: extern "C" fn(u64, u64), arg0: u64, arg1: u64) -> Result<usize, SpawnError> {
    let thread = Thread::new(entry, arg0, arg1).map_err(|_| SpawnError::OutOfMemory)?;
    match SCHED.with(|s| s.insert(thread)) {
        Ok(id) => Ok(id),
        Err(thread) => {
            thread.destroy();
            Err(SpawnError::TableFull)
        }
    }
}

pub fn spawn(entry: extern "C" fn(u64, u64), arg0: u64, arg1: u64) -> Result<usize, SpawnError> {
    match try_spawn(entry, arg0, arg1) {
        Err(e) => {
            if reap_all() == 0 {
                return Err(e);
            }
            try_spawn(entry, arg0, arg1)
        }
        ok => ok,
    }
}

fn try_spawn_user(
    process: Arc<Process>,
    entry: u64,
    sp: u64,
    arg0: u64,
    arg1: u64,
) -> Result<usize, UserSpawnError> {
    let thread =
        Thread::new_user(process, entry, sp, arg0, arg1).map_err(|err| UserSpawnError {
            error: SpawnError::OutOfMemory,
            process: err.process,
        })?;
    match SCHED.with(|s| s.insert(thread)) {
        Ok(id) => Ok(id),
        Err(thread) => {
            let proc = thread.destroy();
            Err(UserSpawnError {
                error: SpawnError::TableFull,
                process: proc.unwrap(),
            })
        }
    }
}

pub fn spawn_user(
    process: Arc<Process>,
    entry: u64,
    sp: u64,
    arg0: u64,
    arg1: u64,
) -> Result<usize, UserSpawnError> {
    match try_spawn_user(process, entry, sp, arg0, arg1) {
        Err(e) => {
            if reap_all() == 0 {
                return Err(e);
            }
            try_spawn_user(e.process, entry, sp, arg0, arg1)
        }
        ok => ok,
    }
}

pub unsafe fn syscall<const N: u16>(a0: u64, a1: u64) -> Result<u64, SysError> {
    let ret: u64;
    unsafe { core::arch::asm!("svc #{n}", n = const N, inlateout("x0") a0 => ret, in("x1") a1) }
    SysError::check(ret)
}

pub fn yield_now() {
    unsafe {
        syscall::<{ Syscall::Yield as u16 }>(0, 0).expect("Yield error");
    }
}

pub fn wait(time: u64) {
    unsafe {
        syscall::<{ Syscall::Wait as u16 }>(time, 0).expect("Wait error");
    }
}

pub fn wait_for_wake() {
    unsafe {
        syscall::<{ Syscall::WaitForWake as u16 }>(0, 0).expect("WaitForWake error");
    }
}

pub(crate) fn tick() -> bool {
    SCHED.with(|s| s.tick())
}

pub(crate) fn switch_on_trap(frame: &mut TrapFrame) -> *mut TrapFrame {
    SCHED.with(|s| s.switch(frame))
}

pub(crate) fn exit_switch_on_trap(frame: &mut TrapFrame) -> *mut TrapFrame {
    SCHED.with(|s| {
        s.kill_current();
        s.switch(frame)
    })
}

pub(crate) fn wait_switch_on_trap(time: usize, frame: &mut TrapFrame) -> *mut TrapFrame {
    SCHED.with(|s| s.wait_and_switch(time, frame))
}

pub(crate) fn wait_for_wake_switch_on_trap(frame: &mut TrapFrame) -> *mut TrapFrame {
    SCHED.with(|s| s.wait_for_wake_and_switch(frame))
}

pub(crate) fn wake_thread(thread_id: usize) {
    SCHED.with(|s| s.wake_thread(thread_id))
}

fn take_dead() -> Option<Thread> {
    SCHED.with(|s| s.take_dead())
}

pub(crate) fn init_idle() {
    SCHED.with(|s| with_cpu(|cpu| s.init_idle(cpu)))
}

pub(crate) extern "C" fn finish_switch() {
    with_cpu(|cpu| SCHED.with(|s| s.finish_switch(cpu)))
}

pub(crate) fn with_current_process<R>(f: impl FnOnce(&Process) -> R) -> Option<R> {
    let process = with_cpu(|cpu| {
        SCHED.with(|s| {
            s.threads[cpu.current.get().unwrap()]
                .as_ref()
                .expect("user thread without a process")
                .process
                .clone()
        })
    });
    process.as_deref().map(f)
}
