#![no_std]
#![no_main]

use core::{
    arch::asm,
    sync::atomic::{AtomicU64, Ordering},
};

use libsys::{entry, println, wait, wait_for_wake};

const MAGIC: u64 = 0x1122_3344_5566_7788;
const KERNEL_ADDR: u64 = 0xFFFF_FF80_4040_0000;

static mut DATA: u64 = MAGIC;
static mut BSS: [u64; 2048] = [0; 2048];

static ATOMIC: AtomicU64 = AtomicU64::new(MAGIC);

entry!(main);

fn main(arg: u64) {
    wait(arg * 10);
    match arg {
        0 => ok_tests(),
        1 => unmapped_tests(),
        2 => kernel_memory_access(),
        3 => kernel_only_syscall(),
        _ => panic!("Unknown test: {arg}"),
    }
}

fn ok_tests() {
    println!("OK tests");

    unsafe {
        let data = &raw mut DATA;
        assert_eq!(data.read_volatile(), MAGIC, ".data was not loaded");
        data.write_volatile(!MAGIC);
        assert_eq!(data.read_volatile(), !MAGIC, ".data write was lost");

        let bss = (&raw mut BSS).cast::<u64>();
        for i in 0..2048 {
            assert_eq!(bss.add(i).read_volatile(), 0, ".bss word {i} is not zero");
            bss.add(i).write_volatile(i as u64);
        }
        for i in 0..2048 {
            assert_eq!(
                bss.add(i).read_volatile(),
                i as u64,
                ".bss word {i} is wrong"
            );
        }
    }

    assert_eq!(
        ATOMIC.load(Ordering::Relaxed),
        MAGIC,
        "ATOMIC's initial value was not MAGIC"
    );

    ATOMIC.store(!MAGIC, Ordering::Relaxed);

    assert_eq!(
        ATOMIC.load(Ordering::Relaxed),
        !MAGIC,
        "ATOMIC's initial value was not set to !MAGIC"
    );

    println!("OK tests pass")
}

fn unmapped_tests() {
    println!("Unmapped memory read test");

    unsafe { asm!("ldr x1, [x0]", in("x0") 0u64) };

    panic!("UNMAPPED MEMORY READ DID NOT CAUSE PANIC");
}

fn kernel_memory_access() {
    println!("Kernel memory read test");

    unsafe { asm!("ldr x1, [x0]", in("x0") KERNEL_ADDR ) }

    panic!("KERNEL MEMORY READ DID NOT CAUSE PANIC");
}

fn kernel_only_syscall() {
    println!("Kernel only syscall test");

    wait_for_wake();
}
