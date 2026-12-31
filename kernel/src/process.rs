use core::{
    fmt::Debug,
    sync::atomic::{AtomicU64, Ordering},
};

use alloc::sync::Arc;
use kcore::handle::HandleTable;

use crate::{addrspace::AddressSpace, channel::ChannelEnd, sync::IrqLock};

static NEXT_PID: AtomicU64 = AtomicU64::new(1);

#[derive(Clone)]
pub enum KernelObject {
    Channel(Arc<ChannelEnd>),
}

pub struct Process {
    id: u64,
    ttbr0: u64,
    space: IrqLock<AddressSpace>,
    handle_table: IrqLock<HandleTable<KernelObject>>,
}

impl Process {
    pub fn id(&self) -> u64 {
        self.id
    }

    pub fn ttbr0(&self) -> u64 {
        self.ttbr0
    }

    pub fn with_space<R>(&self, f: impl FnOnce(&mut AddressSpace) -> R) -> R {
        self.space.with(f)
    }

    pub fn with_handle_table<R>(&self, f: impl FnOnce(&mut HandleTable<KernelObject>) -> R) -> R {
        self.handle_table.with(f)
    }

    pub fn new(space: AddressSpace) -> Self {
        let ttbr0 = space.ttbr0();

        Self {
            id: NEXT_PID.fetch_add(1, Ordering::Relaxed),
            ttbr0,
            space: IrqLock::new(space),
            handle_table: IrqLock::new(HandleTable::new()),
        }
    }
}

impl Debug for Process {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("Process")
            .field("id", &self.id)
            .field("ttbr0", &self.ttbr0)
            .finish_non_exhaustive()
    }
}
