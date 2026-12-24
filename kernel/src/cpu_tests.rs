use crate::{cpu::PerCpu, println};

pub fn cpu_tests(cpu: &PerCpu) {
    println!("Running cpu tests on cpu {}...", cpu.id.get());
}
