use alloc::{boxed::Box, vec::Vec};
use core::cell::Cell;
use core::sync::atomic::{AtomicBool, AtomicPtr, AtomicU64, AtomicUsize, Ordering};

use fdt::Fdt;

use crate::sync::{IrqGuard, IrqLock};
use crate::thread::Stack;
use crate::{read_sys, write_sys};

pub const MPIDR_AFFINITY_MASK: u64 = 0xff_00ff_ffff;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[allow(dead_code)]
pub enum FaultKind {
    Translation,
    Permission,
}

impl FaultKind {
    pub fn from_dfsc(dfsc: u64) -> Option<Self> {
        match dfsc >> 2 {
            0b0001 => Some(Self::Translation),
            0b0011 => Some(Self::Permission),
            _ => None,
        }
    }
}

#[repr(align(64))]
#[allow(dead_code)]
pub struct PerCpu {
    pub id: Cell<usize>,
    pub mpidr: Cell<u64>,
    pub current: Cell<Option<usize>>,
    pub idle: Cell<Option<usize>>,
    pub remaining_ticks: Cell<usize>,
    pub prev: Cell<Option<usize>>,
    pub need_resched: AtomicBool,
    pub ticks: AtomicU64,
    pub in_handler: AtomicBool,
    pub expected_fault: Cell<Option<(FaultKind, u64)>>,
    pub redistributor: Cell<Option<usize>>,
    pub stack_top: Cell<Option<u64>>,
    pub online: AtomicBool,
}

// SAFETY: the `Cell` fields are only touched by the owning CPU, and only while
// its IRQs are masked (hold an IrqGuard). Everything another core may write is
// an atomic.
unsafe impl Sync for PerCpu {}

impl PerCpu {
    pub const fn new() -> Self {
        PerCpu {
            id: Cell::new(0),
            mpidr: Cell::new(0),
            current: Cell::new(None),
            idle: Cell::new(None),
            remaining_ticks: Cell::new(0),
            prev: Cell::new(None),
            need_resched: AtomicBool::new(false),
            ticks: AtomicU64::new(0),
            in_handler: AtomicBool::new(false),
            expected_fault: Cell::new(None),
            redistributor: Cell::new(None),
            stack_top: Cell::new(None),
            online: AtomicBool::new(false),
        }
    }
}

pub static BOOT_CPU: PerCpu = PerCpu::new();
pub static STACKS: IrqLock<Option<&'static mut [Stack]>> = IrqLock::new(None);

static CPU_PTR: AtomicPtr<&'static PerCpu> = AtomicPtr::new(core::ptr::null_mut());
static CPU_LEN: AtomicUsize = AtomicUsize::new(0);

pub fn this_core_mpidr() -> u64 {
    read_sys!("MPIDR_EL1") & MPIDR_AFFINITY_MASK
}

// Points TPIDR_EL1 at `cpu`
pub fn install_on_this_core(cpu: &'static PerCpu) {
    assert_eq!(
        cpu.mpidr.get(),
        this_core_mpidr(),
        "PerCpu installed on the wrong core"
    );
    write_sys!("TPIDR_EL1", cpu as *const PerCpu as u64);
}

pub fn init_boot_cpu() {
    BOOT_CPU.id.set(0);
    BOOT_CPU.mpidr.set(this_core_mpidr());
    install_on_this_core(&BOOT_CPU);
}

pub fn this_cpu(_irqs_masked: &IrqGuard) -> &'static PerCpu {
    let p = read_sys!("TPIDR_EL1") as *const PerCpu;
    debug_assert!(
        !p.is_null() && (p as usize) % core::mem::align_of::<PerCpu>() == 0,
        "this_cpu() called before init_boot_cpu()"
    );
    unsafe { &*p }
}

pub fn init_cpu_list(mpidrs: &[u64]) {
    assert_eq!(
        CPU_LEN.load(Ordering::Acquire),
        0,
        "cpu list initialized twice"
    );
    let boot = BOOT_CPU.mpidr.get();
    assert!(
        mpidrs.contains(&boot),
        "boot CPU {boot:#x} is not listed in the device tree"
    );

    let mut list: Vec<&'static PerCpu> = Vec::with_capacity(mpidrs.len());
    list.push(&BOOT_CPU);
    for &m in mpidrs.iter().filter(|&&m| m != boot) {
        debug_assert!(
            !list.iter().any(|c| c.mpidr.get() == m),
            "duplicate MPIDR {m:#x} in the device tree"
        );
        // Leaked on purpose: these structs must never move or be freed.
        let cpu: &'static PerCpu = Box::leak(Box::new(PerCpu::new()));
        cpu.id.set(list.len());
        cpu.mpidr.set(m);

        list.push(cpu);
    }

    let list: &'static [&'static PerCpu] = list.leak();
    CPU_PTR.store(list.as_ptr() as *mut &'static PerCpu, Ordering::Relaxed);
    CPU_LEN.store(list.len(), Ordering::Release); // publishes the pointer above
}

pub fn cpus() -> &'static [&'static PerCpu] {
    let n = CPU_LEN.load(Ordering::Acquire);
    if n == 0 {
        return &[]; // never from_raw_parts(null, 0): that is undefined behavior
    }
    let p = CPU_PTR.load(Ordering::Relaxed);
    unsafe { core::slice::from_raw_parts(p, n) }
}

pub fn cpu_count() -> usize {
    CPU_LEN.load(Ordering::Acquire)
}

pub fn mpidrs_from_fdt(fdt: &Fdt) -> Vec<u64> {
    let mut out = Vec::new();
    let Some(cpus) = fdt.find_node("/cpus") else {
        return out;
    };
    for node in cpus.children() {
        if node.property("device_type").and_then(|p| p.as_str()) != Some("cpu") {
            continue;
        }
        let disabled = node
            .property("status")
            .and_then(|p| p.as_str())
            .is_some_and(|s| s != "okay" && s != "ok");
        if disabled {
            continue;
        }
        let Some(reg) = node.property("reg") else {
            continue;
        };
        if let Some(v) = read_be(reg.value) {
            out.push(v & MPIDR_AFFINITY_MASK);
        }
    }
    out
}

pub fn allocate_stacks() {
    let mut stacks = Vec::new();

    for cpu in cpus().iter().skip(1) {
        let stack = Stack::new()
            .unwrap_or_else(|| panic!("Could not allocate stack for CPU {}", cpu.id.get()));

        cpu.stack_top.set(Some(stack.head()));
        stacks.push(stack);
    }

    let stacks = Box::leak(stacks.into_boxed_slice());

    STACKS.with(|storage| {
        assert!(storage.is_none(), "CPU stacks already allocated");
        *storage = Some(stacks);
    });
}

fn read_be(cells: &[u8]) -> Option<u64> {
    match cells.len() {
        4 => Some(u32::from_be_bytes(cells.try_into().ok()?) as u64),
        8 => Some(u64::from_be_bytes(cells.try_into().ok()?)),
        _ => None,
    }
}

pub fn with_cpu<R>(f: impl FnOnce(&PerCpu) -> R) -> R {
    let g = IrqGuard::new();
    f(this_cpu(&g))
}

pub fn try_this_cpu(_irqs_masked: &IrqGuard) -> Option<&'static PerCpu> {
    let p = read_sys!("TPIDR_EL1") as *const PerCpu;
    // null or misaligned: not installed (yet)
    (!p.is_null() && (p as usize) % core::mem::align_of::<PerCpu>() == 0).then(|| unsafe { &*p })
}

pub fn try_with_cpu<R>(f: impl FnOnce(&PerCpu) -> R) -> Option<R> {
    let g = IrqGuard::new();
    match try_this_cpu(&g) {
        Some(c) => Some(f(c)),
        None => None,
    }
}

#[cfg(feature = "mmu-tests")]
pub fn expect_far_fault(kind: FaultKind, far: u64) {
    with_cpu(|c| c.expected_fault.set(Some((kind, far))));
}

#[cfg(feature = "mmu-tests")]
pub fn take_expected_fault(kind: FaultKind, far: u64) -> bool {
    let g = IrqGuard::new();
    let Some(c) = try_this_cpu(&g) else {
        return false;
    };
    let hit = c.expected_fault.get() == Some((kind, far));
    if hit {
        c.expected_fault.set(None);
    }
    hit
}
