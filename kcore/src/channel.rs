use abi::SysError;
use alloc::{collections::VecDeque, vec::Vec};

pub const MAX_QUEUED: usize = 16;

pub struct ChannelState {
    queues: [VecDeque<Vec<u8>>; 2],
    closed: [bool; 2],
}

impl ChannelState {
    pub const fn new() -> Self {
        Self {
            queues: [VecDeque::new(), VecDeque::new()],
            closed: [false; 2],
        }
    }

    pub fn push(&mut self, data: Vec<u8>, side: usize) -> Result<(), SysError> {
        let peer = 1 - side;

        if self.closed[peer] {
            return Err(SysError::ChannelPeerClosed);
        }

        if self.queues[peer].len() >= MAX_QUEUED {
            return Err(SysError::WouldBlock);
        }

        self.queues[peer]
            .try_reserve(1)
            .map_err(|_| SysError::WouldBlock)?;

        self.queues[peer].push_back(data);

        Ok(())
    }

    pub fn pop(&mut self, side: usize, max_len: usize) -> Result<Vec<u8>, SysError> {
        let peer = 1 - side;

        if self.queues[side].is_empty() {
            return Err(if self.closed[peer] {
                SysError::ChannelPeerClosed
            } else {
                SysError::WouldBlock
            });
        }

        if let Some(msg) = self.queues[side].front()
            && msg.len() > max_len
        {
            return Err(SysError::BufferTooSmall);
        }

        Ok(self.queues[side].pop_front().unwrap())
    }

    pub fn close(&mut self, side: usize) {
        self.closed[side] = true;
        self.queues[side].clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::{vec, vec::Vec};

    #[test]
    fn messages_go_to_the_peer_in_order() {
        let mut ch = ChannelState::new();
        ch.push(vec![1], 0).unwrap();
        ch.push(vec![2, 2], 0).unwrap();

        // the sender doesn't receive its own messages
        assert_eq!(ch.pop(0, 64), Err(SysError::WouldBlock));
        assert_eq!(ch.pop(1, 64), Ok(vec![1]));
        assert_eq!(ch.pop(1, 64), Ok(vec![2, 2]));
        assert_eq!(ch.pop(1, 64), Err(SysError::WouldBlock));
    }

    #[test]
    fn queue_is_bounded_per_direction() {
        let mut ch = ChannelState::new();
        for i in 0..MAX_QUEUED {
            ch.push(vec![i as u8], 0).unwrap();
        }
        assert_eq!(ch.push(vec![99], 0), Err(SysError::WouldBlock));
        assert_eq!(ch.push(vec![99], 1), Ok(())); // the other direction is free

        ch.pop(1, 64).unwrap();
        assert_eq!(ch.push(vec![99], 0), Ok(()));
    }

    #[test]
    fn small_buffer_keeps_the_message() {
        let mut ch = ChannelState::new();
        ch.push(vec![7; 8], 0).unwrap();
        assert_eq!(ch.pop(1, 7), Err(SysError::BufferTooSmall));
        assert_eq!(ch.pop(1, 8), Ok(vec![7; 8]));
    }

    #[test]
    fn closed_peer_can_still_be_drained() {
        let mut ch = ChannelState::new();
        ch.push(vec![1], 0).unwrap();
        ch.close(0);

        assert_eq!(ch.push(vec![2], 1), Err(SysError::ChannelPeerClosed));
        assert_eq!(ch.pop(1, 64), Ok(vec![1]));
        assert_eq!(ch.pop(1, 64), Err(SysError::ChannelPeerClosed));
    }

    #[test]
    fn empty_message_is_a_message() {
        let mut ch = ChannelState::new();
        ch.push(Vec::new(), 0).unwrap();
        assert_eq!(ch.pop(1, 0), Ok(Vec::new()));
    }
}
