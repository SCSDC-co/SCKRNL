use abi::{
    CHANNEL_MAX_MSG_BYTES, SysError, Syscall,
    handle::{Handle, Rights},
};

use libsys::{
    channel_create, channel_receive, channel_send, close_handle, duplicate_handle, println,
    raw::syscall,
};

use crate::KERNEL_ADDR;

const MSG_MAX: usize = CHANNEL_MAX_MSG_BYTES;

static mut BIG_OUT: [u8; MSG_MAX + 1] = [0; MSG_MAX + 1];
static mut BIG_IN: [u8; MSG_MAX] = [0; MSG_MAX];

fn full_rights() -> Rights {
    Rights::READ.union(Rights::WRITE).union(Rights::DUPLICATE)
}

fn pair() -> (Handle, Handle) {
    channel_create(full_rights(), full_rights()).expect("channel_create")
}

fn close(handle: Handle) {
    close_handle(handle).expect("close_handle");
}

fn expect_msg(handle: Handle, msg: &[u8]) {
    let mut buf = [0u8; 64];
    let n = channel_receive(handle, &mut buf).expect("channel_receive");
    assert_eq!(&buf[..n], msg);
}

fn expect_recv_err(handle: Handle, err: SysError) {
    let mut buf = [0u8; 64];
    assert_eq!(channel_receive(handle, &mut buf), Err(err));
}

pub fn channel_tests() {
    println!("Channel tests");
    channel_round_trip();
    channel_sizes();
    channel_queue_limit();
    channel_bad_pointers();
    channel_peer_closed();
    channel_rights_and_duplicates();
    channel_no_handle_leak();
    println!("Channel tests pass");
}

fn channel_round_trip() {
    let (a, b) = pair();
    expect_recv_err(b, SysError::WouldBlock);

    channel_send(a, b"one").unwrap();
    channel_send(a, b"two").unwrap();
    expect_recv_err(a, SysError::WouldBlock); // never receives its own messages
    expect_msg(b, b"one");
    expect_msg(b, b"two");

    channel_send(b, b"reply").unwrap();
    expect_msg(a, b"reply");

    channel_send(a, b"").unwrap();
    expect_msg(b, b"");

    close(a);
    close(b);
}

fn channel_sizes() {
    let (a, b) = pair();
    let out = unsafe { &mut *(&raw mut BIG_OUT) };
    let input = unsafe { &mut *(&raw mut BIG_IN) };
    for (i, byte) in out.iter_mut().enumerate() {
        *byte = (i % 251) as u8;
    }

    assert_eq!(
        channel_send(a, &out[..MSG_MAX + 1]),
        Err(SysError::BadArguments)
    );
    expect_recv_err(b, SysError::WouldBlock);

    // a full-size message crosses a page boundary
    channel_send(a, &out[..MSG_MAX]).unwrap();
    assert_eq!(
        channel_receive(b, &mut input[..MSG_MAX - 1]),
        Err(SysError::BufferTooSmall)
    );
    assert_eq!(channel_receive(b, input), Ok(MSG_MAX));
    assert!(input[..] == out[..MSG_MAX], "large message was corrupted");

    close(a);
    close(b);
}

fn channel_queue_limit() {
    let (a, b) = pair();

    let mut sent = 0u8;
    loop {
        match channel_send(a, &[sent]) {
            Ok(()) => sent += 1,
            Err(err) => {
                assert_eq!(err, SysError::WouldBlock);
                break;
            }
        }
        assert!(sent < 100, "the queue has no limit");
    }

    expect_msg(b, &[0]);
    channel_send(a, &[sent]).expect("room after one receive");
    for i in 1..=sent {
        expect_msg(b, &[i]);
    }
    expect_recv_err(b, SysError::WouldBlock);

    close(a);
    close(b);
}

fn raw_send(handle: Handle, ptr: u64, len: u64) -> Result<u64, SysError> {
    unsafe { syscall::<{ Syscall::ChannelSend as u16 }>(handle.raw() as u64, ptr, len, 0, 0, 0) }
}

fn raw_receive(handle: Handle, ptr: u64, len: u64) -> Result<u64, SysError> {
    unsafe { syscall::<{ Syscall::ChannelReceive as u16 }>(handle.raw() as u64, ptr, len, 0, 0, 0) }
}

fn channel_bad_pointers() {
    let (a, b) = pair();
    let code = channel_bad_pointers as *const () as u64;

    assert_eq!(raw_send(a, 0, 8), Err(SysError::NotMapped));
    assert_eq!(raw_send(a, KERNEL_ADDR, 8), Err(SysError::OutOfRange));
    expect_recv_err(b, SysError::WouldBlock); // nothing was queued

    channel_send(a, b"keep me").unwrap();
    assert_eq!(raw_receive(b, 0, 64), Err(SysError::NotMapped));
    assert_eq!(raw_receive(b, KERNEL_ADDR, 64), Err(SysError::OutOfRange));
    // our own code is readable but not writable
    assert_eq!(raw_receive(b, code, 64), Err(SysError::AccessDenied));
    expect_msg(b, b"keep me"); // none of the failures ate the message

    close(a);
    close(b);
}

fn channel_peer_closed() {
    let (a, b) = pair();
    channel_send(a, b"last words").unwrap();
    close(a);

    assert_eq!(channel_send(b, b"hello?"), Err(SysError::ChannelPeerClosed));
    expect_msg(b, b"last words");
    expect_recv_err(b, SysError::ChannelPeerClosed);

    close(b);
    assert_eq!(channel_send(b, b"x"), Err(SysError::BadHandle));
}

fn channel_rights_and_duplicates() {
    // one-way channel
    let (rx, tx) = channel_create(Rights::READ, Rights::WRITE).unwrap();
    assert_eq!(channel_send(rx, b"x"), Err(SysError::AccessDenied));
    expect_recv_err(tx, SysError::AccessDenied);
    assert_eq!(
        duplicate_handle(tx, Rights::WRITE),
        Err(SysError::AccessDenied)
    );
    channel_send(tx, b"down").unwrap();
    expect_msg(rx, b"down");
    close(rx);
    close(tx);

    // an end stays open until its last handle is closed
    let (a, b) = pair();
    let copy = duplicate_handle(a, full_rights()).unwrap();
    let read_only = duplicate_handle(a, Rights::READ).unwrap();
    assert_eq!(channel_send(read_only, b"x"), Err(SysError::AccessDenied));

    close(a);
    channel_send(copy, b"still open").unwrap();
    expect_msg(b, b"still open");

    close(copy);
    expect_recv_err(b, SysError::WouldBlock); // read_only still holds the end
    close(read_only);
    expect_recv_err(b, SysError::ChannelPeerClosed);
    close(b);
}

fn channel_no_handle_leak() {
    // more handles than a table holds: fails if close doesn't free slots
    for _ in 0..3000 {
        let (a, b) = pair();
        close(a);
        close(b);
    }
}
