use crate::{
    console,
    layout::{HIGH_BASE, PhysAddr},
    println,
};

fn ttbr1_memory_test() {
    println!("Testing TTBR1 memory...");

    let mut test: u64 = 0;
    let direct = &raw mut test;
    let high = (PhysAddr::from_virt(direct).0 + HIGH_BASE) as *mut u64;

    println!(
        "direct: {:#018x}, high: {:#018x}",
        direct as u64, high as u64
    );

    for i in 0..2048u64 {
        unsafe {
            direct.write_volatile(i);
            assert_eq!(
                high.read_volatile(),
                i,
                "direct write not seen through alias"
            );
            high.write_volatile(!i);
            assert_eq!(direct.read_volatile(), !i, "alias write not seen directly");
        }
    }

    println!("TTBR1 memory test pass.");
}

fn ttbr1_uart_test() {
    let pa = PhysAddr(console::get_base() as u64);
    let direct = pa.to_virt::<u8>().wrapping_add(0xFE0).cast::<u32>();
    let high = (pa.0 + 0xFE0 + HIGH_BASE) as *const u32;

    unsafe {
        assert_eq!(direct.read_volatile() & 0xff, 0x11);
        assert_eq!(high.read_volatile() & 0xff, 0x11);
    }
}

pub fn mmu_tests() {
    println!("Running MMU tests...");
    ttbr1_memory_test();
    ttbr1_uart_test();
}
