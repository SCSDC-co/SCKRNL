#![no_std]
#![no_main]

use crate::addrspace::{AddressSpace, MapError, UserPerms};
use crate::cpu::with_cpu;
use crate::irq::SGI_PANIC;
use crate::layout::{PhysAddr, USER_VA_END};
use crate::mmu::PAGE;
use crate::sched::special_threads::idle;
use crate::sync::RawIrqSpinlock;
use aarch64_cpu::registers::*;
use core::arch::{asm, global_asm};
use core::panic::PanicInfo;
use core::ptr::addr_of;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use fdt::Fdt;
use mmu::Range;
use mmu::Region;
use talc::TalcLock;
use talc::source::Manual;

#[allow(unused_imports)]
use alloc::vec;
#[allow(unused_imports)]
use alloc::vec::Vec;

mod addrspace;
mod asid_allocator;
mod console;
mod cpu;
mod exceptions;
mod frame_allocator;
mod gic;
mod irq;
mod layout;
mod mmu;
mod sched;
mod sync;
mod syscalls;
mod thread;

#[cfg(feature = "sched-tests")]
mod sched_tests;

#[cfg(feature = "cpu-tests")]
mod cpu_tests;

#[cfg(feature = "mmu-tests")]
mod mmu_tests;

extern crate alloc;

#[global_allocator]
static HEAP: TalcLock<RawIrqSpinlock, Manual> = TalcLock::new(Manual);

type FreeList = mmu::RangeSet<32>;

#[macro_export]
macro_rules! read_sys {
    ($name:literal) => {{
        let v: u64;
        unsafe {
            core::arch::asm!(concat!("mrs {}, ", $name), out(reg) v,
                options(nomem, nostack, preserves_flags))
        };
        v
    }};
}

#[macro_export]
macro_rules! write_sys {
    ($name:literal, $val:expr) => {{
        let v: u64 = $val;
        unsafe {
            core::arch::asm!(concat!("msr ", $name, ", {}"), in(reg) v,
                options(nostack, preserves_flags))
        };
    }};
}

global_asm!(
    include_str!("boot.s"),
    PHYS_OFFSET = const layout::PHYS_OFFSET,
    MAIR = const mmu::MAIR,
    TCR_BASE = const mmu::TCR_BASE,
    SCTLR_BASE = const mmu::SCTLR_BASE,
    DEVICE = const mmu::DEVICE,
    EARLY_RAM = const mmu::EARLY_RAM,
);

global_asm!(include_str!("user_program.s"));

const NONE: Region = Region { base: 0, size: 0 };

const USER_TEXT: u64 = 0x40000;

const HEAP_FRAMES: usize = 16384;

unsafe extern "C" {
    static __idmap_text_start: u8;
    static __idmap_text_end: u8;
    static __idmap_data_start: u8;
    static __idmap_data_end: u8;
    static __image_start: u8;
    static __image_end: u8;
    static __text_start: u8;
    static __text_end: u8;
    static __rodata_start: u8;
    static __rodata_end: u8;
    static __user_text_start: u8;
    static __user_text_end: u8;
    static __user_rodata_start: u8;
    static __user_rodata_end: u8;
    static secondary_entry_pa: u64;
}

static TIMER_INTID: AtomicU32 = AtomicU32::new(30);
static READY: AtomicBool = AtomicBool::new(false);
static PANICKING: AtomicBool = AtomicBool::new(false);

#[allow(dead_code)]
fn poweroff() -> ! {
    smc(0x8400_0008, 0, 0, 0);
    loop {
        unsafe { asm!("wfe", options(nomem, nostack)) };
    }
}

#[allow(dead_code)]
fn reboot() -> ! {
    smc(0x8400_0009, 0, 0, 0);
    loop {
        unsafe { asm!("wfe", options(nomem, nostack)) };
    }
}

#[allow(dead_code)]
fn semihost_exit(code: u64) -> ! {
    let block: [u64; 2] = [0x20026, code];
    unsafe {
        asm!(
            "hlt #0xf000",
            in("x0") 0x18u64,
            in("x1") block.as_ptr(),
            options(noreturn)
        );
    }
}

fn smc(id: u64, a1: u64, a2: u64, a3: u64) -> [u64; 4] {
    let (mut r0, mut r1, mut r2, mut r3) = (id, a1, a2, a3);
    unsafe {
        asm!("smc #0",
            inout("x0") r0, inout("x1") r1, inout("x2") r2, inout("x3") r3,
            out("x4") _, out("x5") _, out("x6") _, out("x7") _, out("x8") _,
            out("x9") _, out("x10") _, out("x11") _, out("x12") _, out("x13") _,
            out("x14") _, out("x15") _, out("x16") _, out("x17") _,
            options(nostack));
    }
    [r0, r1, r2, r3]
}

fn push_regs(node: fdt::node::FdtNode<'_, '_>, out: &mut [Region], n: &mut usize) {
    let disabled = node
        .property("status")
        .and_then(|p| p.as_str())
        .is_some_and(|s| s != "okay" && s != "ok");
    if disabled {
        return;
    }
    let Some(regs) = node.reg() else { return };
    for r in regs {
        let size = r.size.unwrap_or(0) as u64;
        if size == 0 {
            continue;
        }
        assert!(*n < out.len(), "too many device regions");
        out[*n] = Region {
            base: r.starting_address as u64,
            size,
        };
        *n += 1;
    }
}

fn init_mmu(fdt: &Fdt, image: (u64, u64), dtb_ptr: u64) -> FreeList {
    let mut mem = [NONE; 8];
    let mut nmem: usize = 0;

    for m in fdt.memory().regions() {
        let Some(size) = m.size else {
            continue;
        };
        assert!(nmem < mem.len(), "Too many ram regions");
        mem[nmem] = Region {
            base: m.starting_address as u64,
            size: size as u64,
        };
        nmem += 1;
    }

    let mut devices = [NONE; 8];
    let mut ndev: usize = 0;

    if let Some(console) = fdt.chosen().stdout() {
        push_regs(console, &mut devices, &mut ndev);
    }

    if let Some(gic) = fdt.find_compatible(&["arm,gic-v3"]) {
        push_regs(gic, &mut devices, &mut ndev);
    }

    mmu::trim_ram(&mut mem[..nmem]);

    let map = unsafe { mmu::build_linear_map(&mem, &devices, image) };

    let mut ranges = FreeList::new();

    for m in &mem[..nmem] {
        if m.size == 0 {
            continue;
        }

        ranges.insert(Range {
            start: m.base,
            end: m.base.saturating_add(m.size),
        });
    }

    mmu::reserve(&mut ranges, image.0, image.1);

    mmu::reserve(
        &mut ranges,
        dtb_ptr,
        dtb_ptr.saturating_add(fdt.total_size() as u64),
    );

    if let Some(reserved_mem) = fdt.find_node("/reserved-memory") {
        for node in reserved_mem.children() {
            let disabled = node
                .property("status")
                .and_then(|p| p.as_str())
                .is_some_and(|s| s != "okay" && s != "ok");
            if disabled {
                continue;
            }

            let Some(regs) = node.reg() else {
                continue;
            };
            for reg in regs {
                let size = reg.size.unwrap_or(0) as u64;
                if size == 0 {
                    continue;
                }
                mmu::reserve(
                    &mut ranges,
                    reg.starting_address as u64,
                    (reg.starting_address as u64).saturating_add(size),
                );
            }
        }
    }

    for reservation in fdt.memory_reservations() {
        if reservation.size() == 0 {
            continue;
        }

        let start = reservation.address() as u64;

        mmu::reserve(
            &mut ranges,
            start,
            start.saturating_add(reservation.size() as u64),
        );
    }

    let optee_size = smc(0xB2000007, 0, 0, 0);

    if optee_size[0] == 0 {
        mmu::reserve(
            &mut ranges,
            optee_size[1],
            optee_size[1].saturating_add(optee_size[2]),
        );
    }

    for r in ranges.iter() {
        assert!(r.start % mmu::PAGE == 0 && r.end % mmu::PAGE == 0);
    }
    ranges.sort();

    for (i, range) in ranges.iter().enumerate() {
        println!(
            "Range {i}: start: {:#018x} end: {:#018x}",
            range.start, range.end
        );
    }

    println!("Free: {} MiB", ranges.total() >> 20);

    mmu::audit_wx(map);

    unsafe {
        mmu::init(map);
    }

    ranges
}

fn init_heap() {
    let run = frame_allocator::alloc_contiguous(HEAP_FRAMES, 512)
        .expect("no contiguous memory for the heap");
    let size = HEAP_FRAMES * PAGE as usize;
    unsafe {
        HEAP.lock()
            .claim(run.addr().to_virt::<u8>(), size)
            .expect("heap claim failed")
    };
}

fn init_cpu(is_secondary: bool) {
    if !mmu::is_active() {
        unsafe {
            mmu::activate();
        }
    }

    if is_secondary {
        let mpidr = MPIDR_EL1.get() & cpu::MPIDR_AFFINITY_MASK;
        if let Some(cpu) = cpu::cpus().iter().find(|cpu| cpu.mpidr.get() == mpidr) {
            cpu::install_on_this_core(cpu);
        } else {
            panic!("Could not find corresponding struct for cpu with MPIDR: {mpidr:#x}")
        }
    }

    #[cfg(feature = "mmu-tests")]
    mmu_tests::mmu_tests();

    CPACR_EL1.set(0);
    TPIDRRO_EL0.set(0);
    CNTKCTL_EL1.set(0);
    PMUSERENR_EL0.set(0);

    unsafe {
        asm!(".arch_extension pan", "msr pan, #1", options(nostack));
    }

    with_cpu(|cpu| {
        unsafe {
            gic::wake_redistributor(cpu.redistributor.get().unwrap());
        }

        if cpu.id.get() != 0 {
            sched::init_idle();
        }

        sched::timer_setup(
            TIMER_INTID.load(Ordering::Acquire),
            cpu.redistributor.get().unwrap() as u64,
        );

        unsafe {
            gic::enable_sgis(cpu.redistributor.get().unwrap());
        }

        #[cfg(feature = "cpu-tests")]
        cpu_tests::cpu_tests(cpu);

        write_sys!("S3_0_C4_C6_0", 0xffu64);
        gic::enable_interrupts();
        cpu.online.store(true, Ordering::Release);
    });
}

fn load_to_space(
    start_addr: u64,
    len: u64,
    start_va: u64,
    perms: UserPerms,
    space: &mut AddressSpace,
) -> Result<(), MapError> {
    let mut remaining_bytes = len;
    let mut count: u64 = 0;
    let mut src = start_addr as *mut u8;

    while remaining_bytes != 0 {
        let frame = frame_allocator::alloc_zeroed_frame().ok_or(MapError::OutOfMemory)?;
        let size = remaining_bytes.min(PAGE);

        unsafe {
            core::ptr::copy_nonoverlapping(src, frame.addr().to_virt(), size as usize);
        }

        let va = start_va + (PAGE * count);
        let pa = frame.addr();

        space.map(va, frame, perms).map_err(|err| {
            frame_allocator::free_frame(err.frame);
            err.error
        })?;

        if perms.executable() {
            mmu::clean_dcache_range(pa.to_virt::<u8>() as usize, size as usize);
        }

        count += 1;
        remaining_bytes -= size;
        unsafe {
            src = src.add(size as usize);
        }
    }

    unsafe {
        asm!("dsb ish", "ic ialluis", "dsb ish", "isb", options(nostack));
    }

    Ok(())
}

#[unsafe(no_mangle)]
#[allow(unreachable_code)]
pub extern "C" fn kmain(dtb_ptr: u64) -> ! {
    cpu::init_boot_cpu();

    let image_start = PhysAddr::from_virt(addr_of!(__image_start)).0;
    assert_eq!(
        dtb_ptr >> 30,
        image_start >> 30,
        "DTB and kernel image must be in the same GiB (early mapping)"
    );

    let el: u64;
    unsafe { asm!("mrs {}, CurrentEL", out(reg) el) };

    let image = (
        PhysAddr::from_virt(&raw const __image_start).0,
        PhysAddr::from_virt(&raw const __image_end).0,
    );

    let fdt = unsafe { Fdt::from_ptr(PhysAddr(dtb_ptr).to_virt()) }.expect("FDT Error");

    if let Some(console) = fdt.chosen().stdout() {
        if let Some(reg) = console.reg().and_then(|mut r| r.next()) {
            console::set_base(reg.starting_address as usize);
        }
    }

    let free = init_mmu(&fdt, image, dtb_ptr);

    let (gicr, _gicd) = gic::init_distributor(&fdt);

    frame_allocator::new_dynamic(&free);

    assert_eq!(
        frame_allocator::free_frames(),
        free.total() / mmu::PAGE - frame_allocator::meta_pages() as u64
    );

    init_heap();

    let mpidrs = cpu::mpidrs_from_fdt(&fdt);
    cpu::init_cpu_list(&mpidrs);
    gic::assign_redistributors(&gicr);

    init_cpu(false);

    println!("Hello from SCKRNL!");
    println!("running at EL{}", (el >> 2) & 3);
    println!("CPU Count: {}", cpu::cpu_count());

    let (intid, flags) = match gic::get_nstimer(&fdt) {
        Ok(v) => v,
        Err(_) => panic!("no usable timer node in the device tree"),
    };
    assert!((16..32).contains(&intid), "timer isn't a PPI");
    println!("timer INTID {intid}, flags {flags:#x}");

    TIMER_INTID.store(intid, Ordering::Release);

    #[cfg(feature = "fault-tests")]
    test_fault();

    #[cfg(feature = "fault-tests")]
    println!("Back to kmain!");

    sched::init();

    #[cfg(feature = "sched-tests")]
    sched::spawn(sched_tests::run, 0).expect("could not spawn test runner");

    sched::dump();

    #[cfg(not(feature = "sched-tests"))]
    sched::spawn(spawner_thread, 10).expect("Could not spawn spawner thread");

    cpu::allocate_stacks();
    mmu::publish_for_secondaries();
    for cpu in cpu::cpus().iter().skip(1) {
        let result = smc(
            0xC4000003,
            cpu.mpidr.get(),
            unsafe { secondary_entry_pa },
            cpu.stack_top
                .get()
                .unwrap_or_else(|| panic!("Missing stack for cpu {}", cpu.id.get())),
        )[0] as i64;

        if result != 0 && result != -5 {
            panic!("PSCI CPU_ON failed for CPU {}: {}", cpu.id.get(), result);
        }

        while !cpu.online.load(Ordering::Acquire) {
            core::hint::spin_loop();
        }
    }

    println!("Done initializing secondaries.");

    let mut space = AddressSpace::new().expect("Could not create AddressSpace");

    load_to_space(
        &raw const __user_text_start as u64,
        &raw const __user_text_end as u64 - &raw const __user_text_start as u64,
        USER_TEXT,
        UserPerms::X,
        &mut space,
    )
    .expect("Could not load user text into space");

    load_to_space(
        &raw const __user_rodata_start as u64,
        &raw const __user_rodata_end as u64 - &raw const __user_rodata_start as u64,
        USER_TEXT + (&raw const __user_rodata_start as u64 - &raw const __user_text_start as u64),
        UserPerms::R,
        &mut space,
    )
    .expect("Could not load user rodata into space");

    let stack_top = USER_VA_END;

    for i in 0..4u64 {
        let stack = frame_allocator::alloc_zeroed_frame().expect("Could not allocate stack frame");

        let va = stack_top - (PAGE * (i + 1));

        space.map(va, stack, UserPerms::RW).unwrap_or_else(|err| {
            panic!(
                "Could not map stack frame to va {va:#018x}. Error: {:#?}",
                err.error
            )
        });
    }

    sched::spawn_user(space, USER_TEXT, USER_VA_END, 0)
        .unwrap_or_else(|err| panic!("Could not spawn user thread. Error: {:#?}", err.error));

    READY.store(true, Ordering::Release);

    sched::timer_enable();
    unsafe { asm!("msr daifclr, #2", options(nostack, preserves_flags)) };

    idle(0);

    println!("\nShutting down");

    poweroff()
}

#[unsafe(no_mangle)]
pub extern "C" fn secondary_kmain() -> ! {
    init_cpu(true);

    while !READY.load(Ordering::Acquire) {
        core::hint::spin_loop();
    }

    sched::timer_enable();
    unsafe { asm!("msr daifclr, #2", options(nostack, preserves_flags)) };

    idle(0)
}

extern "C" fn spawner_thread(num: u64) {
    sched::spawn(test_thread, 1).expect("Could not spawn test thread");
    for _ in 0..num {
        sched::spawn(test_thread, 0).expect("Could not spawn test thread");
    }
}

extern "C" fn test_thread(num: u64) {
    write_sys!(
        "TPIDR_EL0",
        with_cpu(|cpu| (cpu.current.get().unwrap())) as u64
    );
    for _ in 0..20 {
        let cpu_id = with_cpu(|cpu| cpu.id.get());
        println!("Thread {} running on cpu {cpu_id}", read_sys!("TPIDR_EL0"));
        if num == 1 {
            sched::dump();
        }
        aarch64_cpu::asm::wfi();
    }
}

#[cfg(feature = "fault-tests")]
#[allow(static_mut_refs)]
fn test_fault() {
    println!("Testing Exception");
    let reg: u64 = 0xF055F055F055F055;
    unsafe {
        asm!("brk #0xDEAD", in("x0") reg);
    }

    let before = frame_allocator::free_frames();

    println!("Current free frames: {}", before);

    println!("Allocating 512 contiguous frames");
    let cont_pages = match frame_allocator::alloc_contiguous(512, 512) {
        Some(p) => p,
        None => panic!("Could not allocate frames"),
    };

    println!(
        "Free frames after allocation: {}",
        frame_allocator::free_frames()
    );

    assert!(
        cont_pages.addr().0 % 0x200000 == 0,
        "Address is not 2MiB aligned"
    );

    assert_eq!(
        before,
        frame_allocator::free_frames() + 512,
        "Free frame count mismatch"
    );

    println!("Freeing frames");

    frame_allocator::free_contiguous(cont_pages, 512);

    println!(
        "Free frames after frame free: {}",
        frame_allocator::free_frames()
    );

    assert_eq!(
        before,
        frame_allocator::free_frames(),
        "Free frame count mismatch"
    );

    println!("Allocating vector to test heap allocation");

    let mut vector: Vec<u64> = Vec::new();

    for i in 0..10 as u64 {
        vector.push(i);
    }

    drop(vector);

    println!("Allocating out-of-memory vector (shouldn't work)");
    match Vec::<u8>::new().try_reserve(HEAP_FRAMES * PAGE as usize * 2) {
        Ok(_) => panic!("Could allocate vector out of memory"),
        Err(_) => {}
    }

    println!("Allocation errored (good)");

    println!("Testing leaks");

    let start = HEAP.lock().counters().available_bytes;

    for _ in 0..20 {
        let mut v = vec![10];
        for i in 0..5 {
            v.push(i);
        }
    }

    let end = HEAP.lock().counters().available_bytes;

    assert_eq!(
        start, end,
        "Leaks found. Start free memory: {start} bytes, end free memory: {end} bytes"
    );

    println!("Jumping to address 0 (TTBR0 owned, empty table)");
    unsafe { asm!("br {}", in(reg) 0u64) }
}

#[panic_handler]
fn panic(info: &PanicInfo) -> ! {
    gic::mask_interrupts();

    if PANICKING
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_ok()
    {
        let mpidr = MPIDR_EL1.get() & cpu::MPIDR_AFFINITY_MASK;
        for cpu in cpu::cpus() {
            if cpu.mpidr.get() != mpidr {
                gic::send_sgi(cpu.mpidr.get(), SGI_PANIC as u64);
            }
        }

        println!("KERNEL PANIC: {}", info);
    }
    loop {}
}
