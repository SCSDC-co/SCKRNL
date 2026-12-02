use aarch64_cpu::asm::barrier;
use aarch64_cpu::registers::*;

use crate::exceptions::TrapFrame;
use crate::frame_allocator::phys_to_virt;
use crate::sync::{IrqGuard, IrqLock};
use crate::thread::{FramePtr, Thread, ThreadState};
use crate::{print, println};

mod reaper;

const MAX_THREADS: usize = 32;

pub const TICK_HZ: u64 = 1000;
pub const SLICE_TICKS: usize = 10;

static SCHED: IrqLock<Sched> = IrqLock::new(Sched::new());

#[derive(Debug)]
pub enum SpawnError {
    OutOfMemory,
    TableFull,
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
    current: usize,
    idle: usize,
    reaper: usize,
    remaining_ticks: usize,
}

impl Sched {
    pub const fn new() -> Self {
        Sched {
            threads: [const { None }; MAX_THREADS],
            ready: Ring::new(),
            dead: Ring::new(),
            current: 0,
            idle: 0,
            reaper: 0,
            remaining_ticks: 0,
        }
    }

    pub fn init(&mut self) {
        assert!(self.threads[0].is_none(), "scheduler initialized twice");
        self.threads[0] = Some(Thread::boot()); // id 0, state Running, no allocated stack

        let reaper = Thread::new(reaper::thread_reaper, 0).expect("Could not spawn reaper thread");
        self.reaper = self
            .insert(reaper)
            .expect("Could not insert reaper thread into scheduler");

        self.current = 0;
        self.idle = 0;
    }

    pub fn tick(&mut self) -> bool {
        for thread in self.threads.iter_mut().flatten() {
            if thread.status == ThreadState::Waiting
                && let Some(mut time) = thread.wake_in.take()
            {
                time = time.saturating_sub(1);
                if time == 0 {
                    thread.status = ThreadState::Ready;
                    self.ready.push_back(thread.id);
                } else {
                    thread.wake_in = Some(time);
                }
            }
        }

        if self.dead.len != 0
            && self.threads[self.reaper].as_ref().unwrap().status == ThreadState::Waiting
        {
            self.wake_thread(self.reaper);
        }

        if self.current == self.idle {
            return self.ready.len != 0;
        }

        self.remaining_ticks = self.remaining_ticks.saturating_sub(1);

        if self.remaining_ticks == 0 {
            true
        } else {
            false
        }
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

    pub fn dump(&self) {
        for t in &self.threads {
            if let Some(thread) = t {
                println!("Thread id: {}, State: {:?}", thread.id, thread.status)
            }
        }

        println!("Current thread id: {}", self.current);

        if let Some(thread) = &self.threads[self.current] {
            print!("Current thread saved frame is ");
            if thread.saved_frame.is_none() {
                println!("None");
            } else {
                println!("not None (bad)");
            }
        }
    }

    pub fn switch(&mut self, frame: &mut TrapFrame) -> *mut TrapFrame {
        let current_thread = self.threads[self.current]
            .as_mut()
            .expect("Current thread is None");

        current_thread.saved_frame = unsafe { FramePtr::from_raw(frame) };

        match current_thread.status {
            ThreadState::Running => {
                current_thread.status = ThreadState::Ready;
                if self.current != self.idle {
                    self.ready.push_back(self.current);
                }
            }

            ThreadState::Dead => {
                self.dead.push_back(self.current);
            }

            _ => {}
        }

        self.current = self.ready.pop_front().unwrap_or(self.idle);

        let current_thread = self.threads[self.current]
            .as_mut()
            .expect("New thread is None");

        debug_assert_eq!(
            current_thread.status,
            ThreadState::Ready,
            "New thread status is not Ready"
        );

        current_thread.status = ThreadState::Running;

        let thread_frame = current_thread
            .saved_frame
            .take()
            .expect("Thread frame is None");

        self.remaining_ticks = SLICE_TICKS;

        thread_frame.as_ptr()
    }

    fn take_dead(&mut self) -> Option<Thread> {
        let t = self.dead.pop_front()?;
        debug_assert_ne!(t, self.current, "reaping the running thread");
        let thread = self.threads[t]
            .take()
            .expect("dead ring names an empty slot");
        debug_assert_eq!(thread.status, ThreadState::Dead);
        Some(thread)
    }

    fn wait_and_switch(&mut self, time: usize, frame: &mut TrapFrame) -> *mut TrapFrame {
        let current = self.threads[self.current]
            .as_mut()
            .expect("Current thread is None");

        current.status = ThreadState::Waiting;
        current.wake_in = Some(time);

        self.switch(frame)
    }

    fn wait_for_wake_and_switch(&mut self, frame: &mut TrapFrame) -> *mut TrapFrame {
        let current = self.threads[self.current]
            .as_mut()
            .expect("Current thread is None");

        current.status = ThreadState::Waiting;
        current.wake_in = None;

        self.switch(frame)
    }

    fn wake_thread(&mut self, thread_id: usize) {
        let thread = self.threads[thread_id]
            .as_mut()
            .expect("Target thread could not be found");

        assert_eq!(
            thread.status,
            ThreadState::Waiting,
            "Target thread isn't waiting"
        );
        assert!(
            thread.wake_in.is_none(),
            "Target thread isn't waiting for an event"
        );

        thread.status = ThreadState::Ready;
        self.ready.push_back(thread_id);
    }

    fn kill_current(&mut self) {
        assert_ne!(self.current, self.idle, "Idle thread cannot be killed");
        let target_thread = self.threads[self.current]
            .as_mut()
            .expect("New thread is None");

        target_thread.status = ThreadState::Dead;
    }
}

pub fn init() {
    SCHED.with(|s| s.init());
}

pub fn timer_init(timer_intid: u32, gicr: u64) {
    let _guard = IrqGuard::new();
    let period = CNTFRQ_EL0.get() / TICK_HZ;
    CNTP_CVAL_EL0.set(CNTPCT_EL0.get() + period);
    CNTP_CTL_EL0.write(CNTP_CTL_EL0::ENABLE::SET + CNTP_CTL_EL0::IMASK::CLEAR);
    barrier::isb(barrier::SY);

    assert_ne!(CNTP_CTL_EL0.get() & 1, 0, "Timer was not enabled");

    unsafe {
        let sgi = gicr + 0x10000;
        let reg = |off: u64| phys_to_virt(sgi + off) as *mut u32;
        let r32 = |base: u64, off: u64| phys_to_virt(base + off) as *mut u32;

        (phys_to_virt(sgi + 0x400 + timer_intid as u64) as *mut u8).write_volatile(0xa0);

        reg(0x100).write_volatile(1 << timer_intid);

        while r32(gicr, 0x00).read_volatile() & (1 << 3) != 0 {
            core::hint::spin_loop();
        }

        if reg(0x100).read_volatile() & (1 << timer_intid) == 0 {
            panic!("INTID {timer_intid} could not be enabled");
        }
    }
}

pub fn dump() {
    SCHED.with(|s| s.dump())
}

pub fn spawn(entry: extern "C" fn(u64), arg: u64) -> Result<usize, SpawnError> {
    let thread = Thread::new(entry, arg).map_err(|_| SpawnError::OutOfMemory)?;
    match SCHED.with(|s| s.insert(thread)) {
        Ok(id) => Ok(id),
        Err(thread) => {
            thread.destroy();
            Err(SpawnError::TableFull)
        }
    }
}

pub fn yield_now() {
    unsafe { core::arch::asm!("svc #0", options(nostack)) };
}

pub fn wait(time: u64) {
    unsafe { core::arch::asm!("svc #2", options(nostack), in("x0") time) }
}

pub fn wait_for_wake() {
    unsafe { core::arch::asm!("svc #3", options(nostack)) }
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
