use core::arch::asm;

use aarch64_cpu::registers::{Read, TTBR0_EL1, Write};

use crate::{
    addrspace::{AddressSpace, MapError, UserPerms},
    cpu::{self, FaultKind, with_cpu},
    frame_allocator::{self, Frame},
    layout::USER_VA_END,
    mmu::{self, AF, AP_RO, AP_USER, ATTR_NORMAL, NG, PAGE, PAGE_DESC, PXN, SH_INNER, UXN, VALID},
    println, semihost_exit,
    sync::IrqGuard,
};

fn with_clean_ttbr0(f: impl FnOnce()) {
    let _g = IrqGuard::new();
    let saved = TTBR0_EL1.get();
    f();
    TTBR0_EL1.set(saved);
    unsafe { asm!("isb", options(nostack)) };
}

fn marked_frame(marker: u64) -> Frame {
    let f = frame_allocator::alloc_zeroed_frame().unwrap();
    unsafe { f.addr().to_virt::<u64>().write_volatile(marker) };
    f
}

unsafe fn probe_read(va: u64) -> u64 {
    let mut v = 0xDEAD_DEAD_DEAD_DEAD_u64; // stays if the load is skipped
    unsafe { asm!("ldr {0}, [{1}]", inout(reg) v, in(reg) va, options(nostack, readonly)) };
    v
}
unsafe fn probe_write(va: u64, val: u64) {
    unsafe { asm!("str {0}, [{1}]", in(reg) val, in(reg) va, options(nostack)) };
}

fn assert_faults(kind: FaultKind, va: u64, f: impl FnOnce()) {
    cpu::expect_far_fault(kind, va);
    f();
    assert!(
        with_cpu(|c| c.expected_fault.get().is_none()),
        "no fault at {va:#x}"
    );
}

fn assert_map_fail(va: u64, expected_error: MapError, addrs: &mut AddressSpace) {
    let frame = marked_frame(0);

    match addrs.map(va, frame, UserPerms::R) {
        Ok(_) => panic!("Mapped frame to invalid va {:#018x}", va),
        Err(e) => {
            if e.error == expected_error {
                frame_allocator::free_frame(e.frame);
            } else {
                panic!(
                    "Map fail for {va:#018x} with unexpected error {:#?}",
                    e.error
                )
            }
        }
    };
}

fn asid_violation_test() {
    println!("Running asid violation test");

    let mark_a: u64 = 0xAAAA;
    let mark_b: u64 = 0xBBBB;
    let va_map: u64 = 0xF000;

    let frame_a = marked_frame(mark_a);
    let frame_b = marked_frame(mark_b);

    let mut addrs_a = AddressSpace::new().expect("Could not create addrspace A");
    let mut addrs_b = AddressSpace::new().expect("Could not create addrspace B");

    addrs_a
        .map(va_map, frame_a, UserPerms::R)
        .unwrap_or_else(|err| {
            frame_allocator::free_frame(err.frame);
            panic!("Could not map frame A. Error: {:#?}", err.error)
        });
    addrs_b
        .map(va_map, frame_b, UserPerms::R)
        .unwrap_or_else(|err| {
            frame_allocator::free_frame(err.frame);
            panic!("Could not map frame B. Error: {:#?}", err.error)
        });

    addrs_a.activate();

    unsafe {
        assert_eq!(
            probe_read(va_map),
            mark_a,
            "Marked frame A did not match expected value"
        )
    };

    addrs_b.activate();

    unsafe {
        assert_eq!(
            probe_read(va_map),
            mark_b,
            "Marked frame B did not match expected value"
        )
    };

    addrs_a.activate();

    unsafe {
        assert_eq!(
            probe_read(va_map),
            mark_a,
            "Marked frame A did not match expected value"
        )
    };

    mmu::activate_empty_ttbr0();

    assert_faults(FaultKind::Translation, va_map, || unsafe {
        probe_read(va_map);
    });

    println!("Asid violation test pass")
}

fn unmap_test() {
    println!("Running unmap test");

    let mark_a: u64 = 0xAAAA;
    let mark_b: u64 = 0xBBBB;
    let va_a: u64 = 0xA000;
    let va_b: u64 = 0xB000;

    let frame_a = marked_frame(mark_a);
    let frame_b = marked_frame(mark_b);

    let mut addrs = AddressSpace::new().expect("Could not create addrspace A");

    addrs
        .map(va_a, frame_a, UserPerms::R)
        .unwrap_or_else(|err| {
            frame_allocator::free_frame(err.frame);
            panic!("Could not map frame A. Error: {:#?}", err.error)
        });

    addrs
        .map(va_b, frame_b, UserPerms::R)
        .unwrap_or_else(|err| {
            frame_allocator::free_frame(err.frame);
            panic!("Could not map frame B. Error: {:#?}", err.error)
        });

    addrs.activate();

    unsafe {
        assert_eq!(
            probe_read(va_a),
            mark_a,
            "Marked frame A did not match expected value"
        )
    };

    unsafe {
        assert_eq!(
            probe_read(va_b),
            mark_b,
            "Marked frame B did not match expected value"
        )
    };

    assert!(addrs.unmap(va_b).is_some(), "Could not unmap frame B");

    unsafe {
        assert_eq!(
            probe_read(va_a),
            mark_a,
            "Marked frame A did not match expected value"
        )
    };

    assert_faults(FaultKind::Translation, va_b, || unsafe {
        probe_read(va_b);
    });

    mmu::activate_empty_ttbr0();
    println!("Unmap test pass");
}

fn invalid_unmap_test() {
    println!("Running invalid unmap test");

    let mut addrs = AddressSpace::new().expect("Could not create address space");

    let frame = marked_frame(0);

    addrs
        .map(0, frame, UserPerms::R)
        .unwrap_or_else(|err| panic!("Could not map frame A. Error: {:#?}", err.error));

    match addrs.unmap(USER_VA_END) {
        None => {}
        Some(_) => panic!("unmap returned with va as USER_VA_END"),
    };

    match addrs.unmap(1 << 39) {
        None => {}
        Some(_) => panic!("unmap returned with va as 1 << 39"),
    };

    match addrs.unmap(0x1000) {
        None => {}
        Some(_) => panic!("unmap returned with va as 0x1000"),
    };

    match addrs.unmap(0) {
        Some(f) => frame_allocator::free_frame(f),
        None => panic!("unmap returned None for mapped address 0"),
    };

    match addrs.unmap(0) {
        None => {}
        Some(_) => panic!("unmap returned for unmapped address 0"),
    }

    mmu::activate_empty_ttbr0();
    println!("Invalid unmap test pass");
}

fn invalid_map_test() {
    println!("Running invalid map test");

    let mut addrs = AddressSpace::new().expect("Could not create address space");

    assert_map_fail(USER_VA_END, MapError::InvalidVA, &mut addrs);

    let frame = marked_frame(0);
    addrs
        .map(USER_VA_END - PAGE, frame, UserPerms::R)
        .unwrap_or_else(|err| {
            panic!(
                "Could not map frame to valid VA {:#018x}. Error: {:#?}",
                USER_VA_END - PAGE,
                err.error
            )
        });

    let frame = addrs
        .unmap(USER_VA_END - PAGE)
        .expect("Could not unmap mapped frame at USER_VA_END - PAGE");

    assert_map_fail(1, MapError::BadAlignment, &mut addrs);

    addrs.map(0, frame, UserPerms::R).unwrap_or_else(|err| {
        panic!(
            "Could not map frame to valid VA {:#018x}. Error: {:#?}",
            0, err.error
        )
    });

    assert_map_fail(0, MapError::AlreadyMapped, &mut addrs);

    frame_allocator::free_frame(addrs.unmap(0).unwrap());

    mmu::activate_empty_ttbr0();
    println!("Invalid map test pass");
}

fn permission_check_tests() {
    println!("Running map permission tests...");
    let always = VALID | PAGE_DESC | AF | NG | PXN | (ATTR_NORMAL << 2) | SH_INNER;

    let mut frame = Some(marked_frame(u64::MAX));
    let mut addrs = AddressSpace::new().expect("Could not create address space");

    for perms in UserPerms::ALL {
        let f = frame.take().unwrap();

        let pa = f.addr();
        addrs
            .map(0, f, perms)
            .unwrap_or_else(|err| panic!("Could not map frame to VA 0. Error: {:#?}", err.error));

        let expected = always
            | if perms.readable() { AP_USER } else { 0 }
            | if !perms.writable() { AP_RO } else { 0 }
            | if !perms.executable() { UXN } else { 0 }
            | pa.0;

        let leaf_desc = addrs
            .leaf_desc(0)
            .expect("Could not get leaf permissions for valid leaf");

        assert_eq!(leaf_desc, expected);

        frame = Some(addrs.unmap(0).unwrap());
    }

    frame_allocator::free_frame(frame.take().unwrap());
    mmu::activate_empty_ttbr0();
    println!("Map permission tests pass")
}

fn permission_tests() {
    println!("Running permission tests...");

    let mark = u64::MAX;
    let va: u64 = 0x1000;

    let mut frame = Some(marked_frame(mark));
    let mut addrs = AddressSpace::new().expect("Could not create address space");

    addrs.activate();

    for perms in UserPerms::ALL {
        let f = frame.take().unwrap();

        addrs
            .map(va, f, perms)
            .unwrap_or_else(|err| panic!("Could not map frame to VA 0. Error: {:#?}", err.error));

        unsafe {
            assert_eq!(probe_read(va), mark);
        }

        if perms.writable() {
            unsafe {
                probe_write(va, 0);
                assert_eq!(probe_read(va), 0);

                probe_write(va, mark);
            }
        } else {
            assert_faults(FaultKind::Permission, va, || unsafe {
                probe_write(va, 0);
            });
        }

        frame = Some(addrs.unmap(va).unwrap());
    }

    frame_allocator::free_frame(frame.unwrap());
    mmu::activate_empty_ttbr0();
    println!("Permission tests pass")
}

fn drop_test() {
    println!("Running drop test");
    let before = frame_allocator::free_frames();

    let mut addrs = AddressSpace::new().expect("Could not create address space");

    for va in [0x1000u64, 0x200000u64, 0x40000000u64] {
        let frame = marked_frame(va);
        addrs
            .map(va, frame, UserPerms::R)
            .unwrap_or_else(|err| panic!("Could not map frame to va. Error: {:#?}", err.error));
    }

    assert_ne!(before, frame_allocator::free_frames());

    drop(addrs);
    assert_eq!(before, frame_allocator::free_frames());
    println!("Drop test pass");
}

pub fn mmu_tests() {
    println!("Running MMU tests...");
    with_cpu(|cpu| {
        if cpu.id.get() == 0 {
            asid_violation_test();
            unmap_test();
            invalid_unmap_test();
            invalid_map_test();
            permission_check_tests();
            permission_tests();
            drop_test();
        }
    });
    println!("MMU Tests ran");
}
