use abi::{
    SysError,
    handle::{Handle, Rights},
};
use alloc::{sync::Arc, vec::Vec};
use kcore::channel::ChannelState;

use crate::{process::KernelObject, sched, sync::IrqLock};

struct Channel {
    state: IrqLock<ChannelState>,
}

impl Channel {
    pub const fn new() -> Self {
        Self {
            state: IrqLock::new(ChannelState::new()),
        }
    }
}

pub struct ChannelEnd {
    channel: Arc<Channel>,
    side: usize,
}

impl ChannelEnd {
    pub fn new_pair() -> (Arc<Self>, Arc<Self>) {
        let channel = Arc::new(Channel::new());

        let a = Arc::new(Self {
            channel: channel.clone(),
            side: 0,
        });

        let b = Arc::new(Self {
            channel: channel.clone(),
            side: 1,
        });

        (a, b)
    }

    pub fn send(&self, data: Vec<u8>) -> Result<(), SysError> {
        self.channel.state.with(|s| s.push(data, self.side))
    }

    pub fn recv(&self, max_len: usize) -> Result<Vec<u8>, SysError> {
        self.channel.state.with(|s| s.pop(self.side, max_len))
    }
}

impl Drop for ChannelEnd {
    fn drop(&mut self) {
        self.channel.state.with(|s| s.close(self.side))
    }
}

pub fn current_channel(raw: u64, needed: Rights) -> Result<Arc<ChannelEnd>, SysError> {
    let handle_raw = u32::try_from(raw).map_err(|_| SysError::BadHandle)?;
    let handle = Handle::from_raw(handle_raw);

    sched::with_current_process(|proc| {
        proc.with_handle_table(|table| match table.get(handle, needed)? {
            KernelObject::Channel(end) => Ok::<_, SysError>(end.clone()),
        })
    })
    .expect("user thread without a process")
}
