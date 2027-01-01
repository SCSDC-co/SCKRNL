#![no_std]
#![no_main]

mod channels;

use core::{
    arch::asm,
    sync::atomic::{AtomicU64, Ordering},
};

use abi::{
    SysError, Syscall,
    handle::{Handle, Rights},
};
use libsys::{
    close_handle, duplicate_handle, entry, println,
    raw::{syscall, syscall_dyn},
    wait,
};

const MAGIC: u64 = 0x1122_3344_5566_7788;
const KERNEL_ADDR: u64 = 0xFFFF_FF80_4040_0000;

static mut DATA: u64 = MAGIC;
static mut BSS: [u64; 2048] = [0; 2048];

static ATOMIC: AtomicU64 = AtomicU64::new(MAGIC);

entry!(main);

fn main(arg: u64, _: u64) {
    wait(arg * 10);
    match arg {
        0 => ok_tests(),
        1 => unmapped_tests(),
        2 => kernel_memory_access(),
        3 => kernel_only_syscall(),
        4 => float_test(),
        5 => cntcvct_test(),
        6 => pmccntr_test(),
        7 => handle_error_tests(),
        8 => channels::channel_tests(),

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

fn handle_error_tests() {
    println!("Handle error tests");

    for raw in [0, 1, 0x1_0000, 0xDEAD_BEEF, u32::MAX] {
        let handle = Handle::from_raw(raw);
        assert_eq!(
            close_handle(handle),
            Err(SysError::BadHandle),
            "close {raw:#x}"
        );
        assert_eq!(
            duplicate_handle(handle, Rights::READ),
            Err(SysError::BadHandle),
            "duplicate {raw:#x}"
        );
    }

    const CLOSE: u16 = Syscall::HandleClose as u16;
    const DUPLICATE: u16 = Syscall::HandleDuplicate as u16;

    let ret = unsafe { syscall::<CLOSE>(1 << 32, 0, 0, 0, 0, 0) };
    assert_eq!(ret, Err(SysError::BadHandle), "close with high bits");

    for rights in [1 << 31, 1 << 32] {
        let ret = unsafe { syscall::<DUPLICATE>(0, rights, 0, 0, 0, 0) };
        assert_eq!(ret, Err(SysError::BadArguments), "rights {rights:#x}");
    }

    let ret = unsafe { syscall_dyn(0xABCD, 0, 0, 0, 0, 0, 0) };
    assert_eq!(ret, Err(SysError::UnknownSyscall), "unknown syscall");

    println!("Handle error tests pass");
}
