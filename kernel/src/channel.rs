use abi::SysError;
use alloc::{sync::Arc, vec::Vec};
use kcore::channel::ChannelState;

use crate::sync::IrqLock;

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
