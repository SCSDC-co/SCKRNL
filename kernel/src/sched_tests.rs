//! Scheduler self-tests.

use core::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, AtomicUsize, Ordering};

use aarch64_cpu::registers::*;

use crate::sched::{self, wait};
use crate::sync::IrqGuard;
use crate::{frame_allocator, println};

static FAILURES: AtomicUsize = AtomicUsize::new(0);

macro_rules! check {
    ($cond:expr, $($msg:tt)+) => {
        if $cond {
            println!("  ok:   {}", stringify!($cond));
        } else {
            FAILURES.fetch_add(1, Ordering::SeqCst);
            println!("  FAIL: {} -- {}", stringify!($cond), format_args!($($msg)+));
        }
    };
}

fn elapsed_ms(start: u64) -> u64 {
    (CNTPCT_EL0.get() - start) * 1000 / CNTFRQ_EL0.get()
}

/// Wait until the free-frame count stops changing, so leftover zombies from
/// earlier tests are reaped before we take a baseline.
fn settle() {
    let mut last = frame_allocator::free_frames();
    for _ in 0..50 {
        wait(100);
        let now = frame_allocator::free_frames();
        if now == last {
            return;
        }
        last = now;
    }
}

// ---------------------------------------------------------------------------
// 1. Yield alternation: two threads yielding must strictly alternate.
// ---------------------------------------------------------------------------

const LOG_CAP: usize = 64;
static LOG: [AtomicU8; LOG_CAP] = [const { AtomicU8::new(0) }; LOG_CAP];
static LOG_LEN: AtomicUsize = AtomicUsize::new(0);

fn log(tag: u8) {
    let i = LOG_LEN.fetch_add(1, Ordering::SeqCst);
    if i < LOG_CAP {
        LOG[i].store(tag, Ordering::SeqCst);
    }
}

extern "C" fn yielder(tag: u64, _: u64) {
    for _ in 0..16 {
        // IRQs stay masked from the log write through the yield, so a timer
        // tick cannot reorder the two threads; only the yields do.
        let _g = IrqGuard::new();
        log(tag as u8);
        sched::yield_now();
    }
}

fn test_yield_alternation() {
    println!("[yield alternation]");
    LOG_LEN.store(0, Ordering::SeqCst);
    {
        // Spawn both with IRQs masked so neither can start before the other exists.
        let _g = IrqGuard::new();
        sched::spawn(yielder, 1, 0).expect("spawn A");
        sched::spawn(yielder, 2, 0).expect("spawn B");
    }
    wait(100);

    let n = LOG_LEN.load(Ordering::SeqCst);
    check!(n == 32, "expected 32 log entries, got {n}");
    let mut alternating = n == 32;
    for i in 0..n.min(LOG_CAP) {
        let want = if i % 2 == 0 { 1 } else { 2 };
        if LOG[i].load(Ordering::SeqCst) != want {
            alternating = false;
        }
    }
    check!(alternating, "log was not A,B,A,B,...");
}

// ---------------------------------------------------------------------------
// 2. Sleep order and accuracy: threads must wake in deadline order, not
//    spawn order, and neither early nor much late.
// ---------------------------------------------------------------------------

static WAKE_N: AtomicUsize = AtomicUsize::new(0);
static WAKE_ORDER: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];
static WAKE_MS: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

extern "C" fn sleeper(ms: u64, _: u64) {
    let start = CNTPCT_EL0.get();
    wait(ms);
    let took = elapsed_ms(start);
    let i = WAKE_N.fetch_add(1, Ordering::SeqCst);
    if i < 3 {
        WAKE_ORDER[i].store(ms, Ordering::SeqCst);
        WAKE_MS[i].store(took, Ordering::SeqCst);
    }
}

fn test_sleep_order() {
    println!("[sleep order and accuracy]");
    WAKE_N.store(0, Ordering::SeqCst);
    for ms in [150u64, 50, 100] {
        sched::spawn(sleeper, ms, 0).expect("spawn sleeper");
    }
    wait(400);

    check!(
        WAKE_N.load(Ordering::SeqCst) == 3,
        "only {} of 3 sleepers woke",
        WAKE_N.load(Ordering::SeqCst)
    );
    let want = [50u64, 100, 150];
    for i in 0..3 {
        let got_order = WAKE_ORDER[i].load(Ordering::SeqCst);
        check!(
            got_order == want[i],
            "wake #{i} was the {got_order} ms sleeper"
        );
        let took = WAKE_MS[i].load(Ordering::SeqCst);
        // One tick of slack early (the sleep can start mid-tick), 20 ms late.
        check!(
            took + 1 >= want[i] && took <= want[i] + 20,
            "{} ms sleeper took {took} ms",
            want[i]
        );
    }
}

// ---------------------------------------------------------------------------
// 3. Wait/wake handshake: every wake releases the consumer exactly once.
//    (This does not exercise the lost-wakeup race; that needs a pending-wake flag.)
// ---------------------------------------------------------------------------

static CONSUMED: AtomicUsize = AtomicUsize::new(0);

extern "C" fn consumer(n: u64, _: u64) {
    for _ in 0..n {
        sched::wait_for_wake();
        CONSUMED.fetch_add(1, Ordering::SeqCst);
    }
}

fn test_wait_wake() {
    println!("[wait / wake]");
    const N: u64 = 20;
    CONSUMED.store(0, Ordering::SeqCst);
    let id = sched::spawn(consumer, N, 0).expect("spawn consumer");
    wait(10); // let it reach wait_for_wake()
    for _ in 0..N {
        sched::wake_thread(id); // asserts the target is waiting
        wait(5); // let it consume and block again
    }
    wait(20);
    let got = CONSUMED.load(Ordering::SeqCst);
    check!(got == N as usize, "consumer ran {got} times, expected {N}");
}

// ---------------------------------------------------------------------------
// 4. Preemption: CPU-bound threads that never yield must all make progress,
//    and the sleeping runner must still get the CPU back.
//    A hang here means timer preemption is broken.
// ---------------------------------------------------------------------------

static STOP: AtomicBool = AtomicBool::new(false);
static SPIN: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

extern "C" fn spinner(i: u64, _: u64) {
    while !STOP.load(Ordering::Relaxed) {
        SPIN[i as usize].fetch_add(1, Ordering::Relaxed);
    }
}

fn test_preemption() {
    println!("[preemption fairness]");
    STOP.store(false, Ordering::SeqCst);
    for c in SPIN.iter() {
        c.store(0, Ordering::SeqCst);
    }
    for i in 0..3u64 {
        sched::spawn(spinner, i, 0).expect("spawn spinner");
    }
    wait(1000);

    let counts = [
        SPIN[0].load(Ordering::SeqCst),
        SPIN[1].load(Ordering::SeqCst),
        SPIN[2].load(Ordering::SeqCst),
    ];
    STOP.store(true, Ordering::SeqCst);
    let min = *counts.iter().min().unwrap();
    let max = *counts.iter().max().unwrap();
    println!("  counts: {counts:?}");
    check!(min > 0, "a spinner never ran");
    check!(max <= 3 * min.max(1), "unfair split: min {min}, max {max}");
    wait(50); // let them notice STOP and exit
}

// ---------------------------------------------------------------------------
// 5. Spawn/exit churn: no spawn may fail for good, and every stack must come
//    back (free-frame count returns to its baseline).
// ---------------------------------------------------------------------------

extern "C" fn noop(_: u64, _: u64) {}

fn test_churn() {
    println!("[spawn / exit churn]");
    settle();
    let baseline = frame_allocator::free_frames();

    let mut spawned = 0;
    for i in 0..100u64 {
        let mut tries = 0;
        while sched::spawn(noop, i, 0).is_err() {
            tries += 1;
            if tries > 500 {
                break; // ~2.5 s without room: a real failure
            }
            wait(5);
        }
        if tries <= 500 {
            spawned += 1;
        }
    }
    check!(spawned == 100, "only {spawned} of 100 spawns succeeded");

    let mut waited = 0;
    while frame_allocator::free_frames() != baseline && waited < 2000 {
        wait(10);
        waited += 10;
    }
    let now = frame_allocator::free_frames();
    check!(now == baseline, "free frames {now}, baseline {baseline}");
}

// ---------------------------------------------------------------------------

pub extern "C" fn run(_: u64, _: u64) {
    println!("== scheduler tests ==");
    settle();

    test_yield_alternation();
    test_sleep_order();
    test_wait_wake();
    test_preemption();
    test_churn();

    let failed = FAILURES.load(Ordering::SeqCst);
    println!("== done: {failed} failed check(s) ==");
    crate::semihost_exit(failed as u64)
}
