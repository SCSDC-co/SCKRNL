#![no_std]
#![no_main]

use core::{
    arch::asm,
    sync::atomic::{AtomicU64, Ordering},
};

use abi::Syscall;
use libsys::{entry, println, raw::syscall, wait};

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
        4 => float_test(),
        5 => cntcvct_test(),
        6 => pmccntr_test(),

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

    match unsafe { syscall::<{ Syscall::WaitForWake as u16 }>(0, 0, 0, 0, 0, 0) } {
        Ok(ret) => panic!("Call to kernel-only syscall was valid. Return value: {ret}"),
        Err(err) => println!("Call to kernel-only syscall returned error (good). Error: {err:#?}"),
    };
}

fn float_test() {
    println!("Floating point registers test");
    unsafe {
        asm!(
            ".arch_extension fp",
            "fmov d0, xzr",
            ".arch_extension nofp",
            options(nostack, nomem),
        );
    }
    panic!("BUG: survived an FP instruction at EL0");
}

fn cntcvct_test() {
    println!("CNTVCT_EL0 read test");

    unsafe { asm!("mrs x0, S3_3_C14_C0_2") }

    panic!("Read of register CNTVCT_EL0 did not panic");
}

fn pmccntr_test() {
    println!("PMCCNTR_EL0 read test");

    unsafe { asm!("mrs x0, PMCCNTR_EL0") }

    panic!("Read of register PMCCNTR_EL0 did not panic");
}
