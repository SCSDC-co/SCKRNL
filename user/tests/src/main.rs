#![no_std]
#![no_main]

use core::sync::atomic::{AtomicU64, Ordering};

use libsys::{entry, println, wait};

static TEST: u64 = 10;
static ATOMIC: AtomicU64 = AtomicU64::new(0);

entry!(main);

fn main(_: u64) {
    println!("Hello from rust EL0");

    println!("Static: {TEST}");

    for i in 0..20 {
        let val = ATOMIC.load(Ordering::Relaxed);
        println!(
            "Test number: {i}, Test atomic: {}",
            ATOMIC.load(Ordering::Relaxed)
        );
        ATOMIC.store(val + i, Ordering::Relaxed);
        wait(val * 15);
    }
    panic!("Test panic");
}
