use crate::println;

fn test_ttbr0_invalid() {
    println!("Testing write to ttrbr0 owned address...");
    unsafe {
        core::arch::asm!("str xzr, [{0}]", in(reg) 0usize, options(nostack));
    }
    println!("Wrote to address");
}

pub fn mmu_tests() {
    println!("Running MMU tests...");
    test_ttbr0_invalid();
    println!("MMU Tests ran")
}
