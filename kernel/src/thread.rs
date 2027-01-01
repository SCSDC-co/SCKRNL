use core::{arch::asm, ptr::NonNull};

use alloc::sync::Arc;

use crate::{
    exceptions::TrapFrame,
    frame_allocator::{self, Frame},
    mmu::PAGE,
    process::Process,
};
const STACK_FRAMES: usize = 4;

const STACK_SIZE: usize = STACK_FRAMES * PAGE as usize;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ThreadState {
    Ready,
    Running,
    Waiting,
    Dead,
}

#[derive(Debug, PartialEq, Eq)]
pub enum ThreadCreateError {
    AllocationFailed,
}

#[allow(dead_code)]
pub struct UserThreadCreateError {
    pub error: ThreadCreateError,
    pub process: Arc<Process>,
}

#[derive(Debug)]
pub struct Stack {
    stack: Frame,
}

impl Stack {
    pub fn base<T>(&self) -> *mut T {
        self.stack.addr().to_virt::<T>()
    }

    pub fn head(&self) -> u64 {
        (self.base::<usize>() as usize + STACK_SIZE) as u64
    }

    pub fn new() -> Option<Stack> {
        let stack = frame_allocator::alloc_contiguous(STACK_FRAMES, 16)?;

        Some(Stack { stack })
    }

    pub fn free(self) {
        frame_allocator::free_contiguous(self.stack, STACK_FRAMES);
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct FramePtr(NonNull<TrapFrame>);

// SAFETY: frames live on a thread's own kernel stack and are only touched
// by the scheduler with IRQs masked (IrqGuard held).
unsafe impl Send for FramePtr {}

impl FramePtr {
    /// None if the pointer is null.
    pub unsafe fn from_raw(p: *mut TrapFrame) -> Option<FramePtr> {
        NonNull::new(p).map(FramePtr)
    }

    pub fn as_ptr(self) -> *mut TrapFrame {
        self.0.as_ptr()
    }
}

#[derive(Debug)]
pub struct Thread {
    pub id: usize,
    pub status: ThreadState,
    pub saved_frame: Option<FramePtr>,
    pub wake_at: Option<usize>,
    pub wake_pending: bool,
    pub on_cpu: bool,
    pub process: Option<Arc<Process>>,
    stack: Option<Stack>,
}

impl Thread {
    pub fn new(
        entry: extern "C" fn(u64, u64),
        arg0: u64,
        arg1: u64,
    ) -> Result<Thread, ThreadCreateError> {
        let stack = Stack::new().ok_or(ThreadCreateError::AllocationFailed)?;
        debug_assert!(stack.head() % 16 == 0);

        let frame = (stack.head() - size_of::<TrapFrame>() as u64) as *mut TrapFrame;

        unsafe {
            #[allow(function_casts_as_integer)]
            frame.write(TrapFrame::new(entry as u64, arg0, arg1, thread_exit as u64));
        }

        let saved_frame = unsafe { FramePtr::from_raw(frame) };

        Ok(Thread {
            id: 0,
            status: ThreadState::Ready,
            saved_frame,
            stack: Some(stack),
            wake_at: None,
            wake_pending: false,
            on_cpu: false,
            process: None,
        })
    }

    pub fn boot() -> Thread {
        Thread {
            id: 0,
            status: ThreadState::Running,
            saved_frame: None,
            stack: None,
            wake_at: None,
            wake_pending: false,
            on_cpu: true,
            process: None,
        }
    }

    #[allow(dead_code)]
    pub fn new_user(
        process: Arc<Process>,
        entry: u64,
        sp: u64,
        arg0: u64,
        arg1: u64,
    ) -> Result<Thread, UserThreadCreateError> {
        let Some(kernel_stack) = Stack::new() else {
            return Err(UserThreadCreateError {
                process,
                error: ThreadCreateError::AllocationFailed,
            });
        };

        let frame = (kernel_stack.head() - size_of::<TrapFrame>() as u64) as *mut TrapFrame;

        unsafe {
            frame.write(TrapFrame::new_user(entry, sp, arg0, arg1));
        }

        let saved_frame = unsafe { FramePtr::from_raw(frame) };

        Ok(Thread {
            id: 0,
            status: ThreadState::Ready,
            saved_frame,
            stack: Some(kernel_stack),
            wake_at: None,
            wake_pending: false,
            on_cpu: false,
            process: Some(process),
        })
    }

    pub fn destroy(self) -> Option<Arc<Process>> {
        assert!(self.stack.is_some(), "Thread does not have a stack");
        if let Some(stack) = self.stack {
            stack.free();
        }

        return self.process;
    }
}

pub extern "C" fn thread_exit() -> ! {
    unsafe {
        asm!("svc #1", options(nostack));
        loop {
            asm!("wfe")
        }
    }
}
