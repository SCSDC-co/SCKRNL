use core::arch::asm;

use alloc::sync::Arc;

use crate::{
    addrspace::{AddressSpace, MapError, UserPerms},
    frame_allocator,
    layout::USER_VA_END,
    mmu::{self, PAGE},
    println,
    process::Process,
    sched,
};

static USER_BIN: &[u8] = include_bytes!("../../target/user-tests.bin");

const USER_TEXT: u64 = 0x40000;

/// In the file, the text starts one page after the header.
const FILE_TEXT: u64 = PAGE;
const STACK_PAGES: u64 = 4;

fn header(i: usize) -> u64 {
    u64::from_le_bytes(USER_BIN[i * 8..][..8].try_into().unwrap())
}

fn load_segment(
    space: &mut AddressSpace,
    offset: u64,
    file_len: u64,
    mem_len: u64,
    perms: UserPerms,
) {
    let bytes: &[u8] = if file_len == 0 {
        &[]
    } else {
        let start = (FILE_TEXT + offset) as usize;
        &USER_BIN[start..start + file_len as usize]
    };

    load_to_space(bytes, mem_len, USER_TEXT + offset, perms, space)
        .unwrap_or_else(|err| panic!("Could not load user segment at {offset:#x}: {err:?}"));
}

pub fn spawn(arg0: u64, arg1: u64) {
    let (text_len, rodata_len) = (header(0), header(1));
    let (data_file_len, data_mem_len) = (header(2), header(3));

    let rodata_off = text_len.next_multiple_of(PAGE);
    let data_off = rodata_off + rodata_len.next_multiple_of(PAGE);

    let mut space = AddressSpace::new().expect("Could not create AddressSpace");

    load_segment(&mut space, 0, text_len, text_len, UserPerms::RX);
    load_segment(&mut space, rodata_off, rodata_len, rodata_len, UserPerms::R);
    load_segment(
        &mut space,
        data_off,
        data_file_len,
        data_mem_len,
        UserPerms::RW,
    );

    let stack_base = USER_VA_END - STACK_PAGES * PAGE;
    load_to_space(
        &[],
        STACK_PAGES * PAGE,
        stack_base,
        UserPerms::RW,
        &mut space,
    )
    .expect("Could not map the user stack");

    let proc = Arc::new(Process::new(space));

    match sched::spawn_user(proc, USER_TEXT, USER_VA_END, arg0, arg1) {
        Ok(id) => println!("Spawned user program as thread {id}"),
        Err(err) => panic!("Could not spawn user thread: {:?}", err.error),
    }
}

pub fn load_to_space(
    bytes: &[u8],
    mem_len: u64,
    start_va: u64,
    perms: UserPerms,
    space: &mut AddressSpace,
) -> Result<(), MapError> {
    let mut chunks = bytes.chunks(PAGE as usize);

    for i in 0..mem_len.div_ceil(PAGE) {
        let frame = frame_allocator::alloc_zeroed_frame().ok_or(MapError::OutOfMemory)?;
        let dst = frame.addr().to_virt::<u8>();

        if let Some(chunk) = chunks.next() {
            unsafe { core::ptr::copy_nonoverlapping(chunk.as_ptr(), dst, chunk.len()) };
        }

        if perms.executable() {
            mmu::clean_dcache_range(dst as usize, PAGE as usize);
        }

        space
            .map(start_va + i * PAGE, frame, perms)
            .map_err(|err| {
                frame_allocator::free_frame(err.frame);
                err.error
            })?;
    }

    if perms.executable() {
        unsafe { asm!("dsb ish", "ic ialluis", "dsb ish", "isb", options(nostack)) };
    }
    Ok(())
}
