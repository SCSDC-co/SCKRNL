use aarch64_cpu::{asm::barrier, registers::*};
use core::{
    arch::asm,
    sync::atomic::{AtomicU64, Ordering},
};

use crate::{
    __rodata_end, __rodata_start, __text_end, __text_start,
    layout::{HIGH_BASE, PhysAddr},
};

pub const BLOCK_2M: u64 = 2 << 20;
pub const PAGE: u64 = 4096;

const ATTR_DEVICE: u64 = 0;
const ATTR_NORMAL: u64 = 1;

const SCTLR_BASE: u64 = 0x30d0_0800;
const SCTLR_M: u64 = 1 << 0;
const SCTLR_C: u64 = 1 << 2;
const SCTLR_I: u64 = 1 << 12;
const SCTLR_WXN: u64 = 1 << 19;

const VALID: u64 = 1 << 0;
const TABLE: u64 = 0b11;
const AF: u64 = 1 << 10;
const SH_INNER: u64 = 0b11 << 8;
const SH_OUTER: u64 = 0b10 << 8;
pub(crate) const PXN: u64 = 1 << 53;
const UXN: u64 = 1 << 54;

const NORMAL_RW: u64 = VALID | (ATTR_NORMAL << 2) | SH_INNER | AF | PXN | UXN;
const DEVICE: u64 = VALID | (ATTR_DEVICE << 2) | SH_OUTER | AF | PXN | UXN;

const PAGE_DESC: u64 = 0b11;
pub(crate) const AP_RO: u64 = 1 << 7;
const NORMAL_PAGE: u64 = PAGE_DESC | (ATTR_NORMAL << 2) | SH_INNER | AF;

const KTEXT: u64 = NORMAL_PAGE | AP_RO | UXN; // RX
const KRODATA: u64 = NORMAL_PAGE | AP_RO | PXN | UXN; // RO
const KDATA: u64 = NORMAL_PAGE | PXN | UXN; // RW

pub(crate) const ADDR_MASK: u64 = 0x0000_ffff_ffff_f000;

#[repr(C, align(64))]
struct MmuCfg {
    mair: AtomicU64,
    tcr: AtomicU64,
    root: AtomicU64,
    ttbr1: AtomicU64,
}

static CFG: MmuCfg = MmuCfg {
    mair: AtomicU64::new(0),
    tcr: AtomicU64::new(0),
    ttbr1: AtomicU64::new(0),
    root: AtomicU64::new(0),
};

#[repr(C, align(4096))]
pub struct Table([u64; 512]);

const MAX_L2: usize = 8;
static mut ROOT: Table = Table([0; 512]);
static mut L2: [Table; MAX_L2] = [const { Table([0; 512]) }; MAX_L2];
static mut L2_USED: usize = 0;
const MAX_L3: usize = 4;
static mut L3: [Table; MAX_L3] = [const { Table([0; 512]) }; MAX_L3];
static mut L3_USED: usize = 0;

pub struct Region {
    pub base: u64,
    pub size: u64,
}

#[derive(Clone, Copy)]
pub struct Range {
    pub start: u64,
    pub end: u64,
}

impl Range {
    pub const fn is_empty(&self) -> bool {
        self.start >= self.end
    }
}

pub struct RangeSet<const N: usize> {
    range: [Range; N],
    len: usize,
}

impl<const N: usize> RangeSet<N> {
    pub const fn new() -> Self {
        Self {
            range: [Range { start: 0, end: 0 }; N],
            len: 0,
        }
    }

    pub fn insert(&mut self, x: Range) {
        if x.is_empty() {
            return;
        }
        assert!(self.len < N, "RangeSet full");
        self.range[self.len] = x;
        self.len += 1;
    }
    pub fn subtract(&mut self, x: Range) {
        if x.is_empty() {
            return;
        }
        let mut i = 0;
        while i < self.len {
            let f = self.range[i];
            if x.end <= f.start || x.start >= f.end {
                i += 1;
                continue;
            }

            let left = Range {
                start: f.start,
                end: x.start,
            };
            let right = Range {
                start: x.end,
                end: f.end,
            };
            match (!left.is_empty(), !right.is_empty()) {
                (true, true) => {
                    self.range[i] = left;
                    self.insert(right);
                    i += 1;
                }
                (true, false) => {
                    self.range[i] = left;
                    i += 1;
                }
                (false, true) => {
                    self.range[i] = right;
                    i += 1;
                }
                (false, false) => {
                    self.len -= 1;
                    self.range[i] = self.range[self.len];
                }
            }
        }
    }

    pub fn iter(&self) -> impl Iterator<Item = &Range> {
        self.range[..self.len].iter()
    }

    pub fn sort(&mut self) {
        self.range[..self.len].sort_unstable_by_key(|r| r.start);
    }

    pub fn total(&self) -> u64 {
        self.iter().map(|r| r.end - r.start).sum()
    }

    pub fn mem_start(&self) -> Result<u64, ()> {
        if self.len == 0 {
            return Err(());
        }

        Ok(self.range[0].start)
    }

    pub fn mem_end(&self) -> Result<u64, ()> {
        if self.len == 0 {
            return Err(());
        }

        Ok(self.range[self.len - 1].end)
    }
}

pub fn reserve<const N: usize>(free: &mut RangeSet<N>, start: u64, end: u64) {
    if start >= end {
        return;
    }
    free.subtract(Range {
        start: align_down(start, PAGE),
        end: align_up(end, PAGE),
    });
}

pub const fn align_down(x: u64, a: u64) -> u64 {
    x & !(a - 1)
}
pub const fn align_up(x: u64, a: u64) -> u64 {
    (x + a - 1) & !(a - 1)
}

unsafe fn l2_for(i1: usize) -> *mut u64 {
    unsafe {
        let entry = (&raw mut ROOT).cast::<u64>().add(i1);
        let cur = entry.read();
        if cur & VALID != 0 {
            assert!(cur & 0b10 != 0, "a 1 GiB block is in the way");
            return PhysAddr(cur & ADDR_MASK).to_virt();
        }
        let n = L2_USED;
        assert!(n < MAX_L2, "out of L2 tables");
        L2_USED = n + 1;
        let tbl = (&raw mut L2).cast::<Table>().add(n).cast::<u64>();
        entry.write(PhysAddr::from_virt(tbl).0 | TABLE);
        tbl
    }
}

unsafe fn map_blocks(start: u64, end: u64, attrs: impl Fn(u64) -> u64) {
    assert!(start % BLOCK_2M == 0 && end % BLOCK_2M == 0 && start < end);
    assert!(end <= 1 << 39, "outside the 39-bit TTBR0 range");
    let mut pa = start;
    while pa < end {
        let i1 = ((pa >> 30) & 0x1ff) as usize;
        let i2 = ((pa >> 21) & 0x1ff) as usize;
        unsafe {
            let slot = l2_for(i1).add(i2);
            let desc = pa | attrs(pa);
            let cur = slot.read();
            assert!(cur == 0 || cur == desc, "conflicting mapping at {pa:#x}");
            slot.write(desc);
        }
        pa += BLOCK_2M;
    }
}

pub fn trim_ram(ram: &mut [Region]) {
    for r in ram {
        let start = align_up(r.base, BLOCK_2M);
        let end = align_down(r.base.saturating_add(r.size), BLOCK_2M);
        r.base = start;
        r.size = end.saturating_sub(start);
    }
}

unsafe fn table(pa: u64) -> &'static [u64; 512] {
    unsafe { &*(PhysAddr(pa).to_virt() as *const [u64; 512]) }
}

pub fn attrs_for_page(pa: u64) -> u64 {
    let (ts, te) = (
        PhysAddr::from_virt(&raw const __text_start).0,
        PhysAddr::from_virt(&raw const __text_end).0,
    );
    let (rs, re) = (
        PhysAddr::from_virt(&raw const __rodata_start).0,
        PhysAddr::from_virt(&raw const __rodata_end).0,
    );
    if pa >= ts && pa < te {
        KTEXT
    } else if pa >= rs && pa < re {
        KRODATA
    } else {
        KDATA
    }
}

pub fn walk(root: u64, is_ttbr1: bool, f: &mut impl FnMut(u64, u64, u64)) {
    unsafe {
        for (i1, &d1) in table(root).iter().enumerate() {
            if d1 & 1 == 0 {
                continue;
            }
            let va1 = if is_ttbr1 { HIGH_BASE } else { 0 } | (i1 as u64) << 30;
            if d1 & 2 == 0 {
                f(va1, 1 << 30, d1);
                continue;
            }
            for (i2, &d2) in table(d1 & ADDR_MASK).iter().enumerate() {
                if d2 & 1 == 0 {
                    continue;
                }
                let va2 = va1 | (i2 as u64) << 21;
                if d2 & 2 == 0 {
                    f(va2, 1 << 21, d2);
                    continue;
                }
                for (i3, &d3) in table(d2 & ADDR_MASK).iter().enumerate() {
                    if d3 & 3 == 3 {
                        f(va2 | (i3 as u64) << 12, 1 << 12, d3);
                    }
                }
            }
        }
    }
}

unsafe fn map_image_block(block_pa: u64) {
    unsafe {
        let slot =
            l2_for(((block_pa >> 30) & 0x1ff) as usize).add(((block_pa >> 21) & 0x1ff) as usize);
        assert!(slot.read() == 0, "image block already mapped");

        let n = L3_USED;
        assert!(n < MAX_L3, "out of L3 tables");
        L3_USED = n + 1;
        let l3 = (&raw mut L3).cast::<Table>().add(n).cast::<u64>();

        for i in 0..512u64 {
            let pa = block_pa + i * PAGE;
            l3.add(i as usize).write(pa | attrs_for_page(pa));
        }
        slot.write(PhysAddr::from_virt(l3).0 | TABLE);
    }
}

pub unsafe fn build_identity_map(ram: &[Region], devices: &[Region], image: (u64, u64)) -> u64 {
    let (ts, te) = (
        PhysAddr::from_virt(&raw const __text_start).0,
        PhysAddr::from_virt(&raw const __text_end).0,
    );
    let (rs, re) = (
        PhysAddr::from_virt(&raw const __rodata_start).0,
        PhysAddr::from_virt(&raw const __rodata_end).0,
    );

    assert!(ts % 4096 == 0, "Text start is not aligned");
    assert!(te % 4096 == 0, "Text end is not aligned");
    assert!(rs % 4096 == 0, "Rodata start is not aligned");
    assert!(re % 4096 == 0, "Rodata end is not aligned");

    for r in ram {
        if r.size == 0 {
            continue;
        }
        let (start, end) = (
            align_up(r.base, BLOCK_2M),
            align_down(r.base + r.size, BLOCK_2M),
        );
        let mut pa = start;
        while pa < end {
            if pa < image.1 && pa + BLOCK_2M > image.0 {
                unsafe { map_image_block(pa) };
            } else {
                unsafe { map_blocks(pa, pa + BLOCK_2M, |_| NORMAL_RW) };
            }
            pa += BLOCK_2M;
        }
    }
    for d in devices {
        if d.size == 0 {
            continue;
        }
        let start = align_down(d.base, BLOCK_2M);
        let end = align_up(d.base + d.size, BLOCK_2M);
        unsafe { map_blocks(start, end, |_| DEVICE) };
    }
    unsafe { core::arch::asm!("dsb ish", options(nostack)) };
    PhysAddr::from_virt(&raw const ROOT).0
}

pub unsafe fn init(root: u64) {
    assert!(root % PAGE == 0, "root table is not page-aligned");

    let mut parange: u64;
    unsafe {
        asm!("mrs {}, id_aa64mmfr0_el1", out(reg) parange,
            options(nomem, nostack, preserves_flags));
    }
    parange &= 0b1111;

    let ips = match parange {
        0 => TCR_EL1::IPS::Bits_32,
        1 => TCR_EL1::IPS::Bits_36,
        2 => TCR_EL1::IPS::Bits_40,
        3 => TCR_EL1::IPS::Bits_42,
        4 => TCR_EL1::IPS::Bits_44,
        _ => TCR_EL1::IPS::Bits_48,
    };

    // Written here only to build the values; read back so every core gets
    // exactly what the boot core got.
    MAIR_EL1.write(
        MAIR_EL1::Attr0_Device::nonGathering_nonReordering_EarlyWriteAck
            + MAIR_EL1::Attr1_Normal_Outer::WriteBack_NonTransient_ReadWriteAlloc
            + MAIR_EL1::Attr1_Normal_Inner::WriteBack_NonTransient_ReadWriteAlloc
            + MAIR_EL1::Attr2_Normal_Outer::NonCacheable
            + MAIR_EL1::Attr2_Normal_Inner::NonCacheable,
    );
    TCR_EL1.write(
        TCR_EL1::T0SZ.val(25)
            + TCR_EL1::TG0::KiB_4
            + TCR_EL1::SH0::Inner
            + TCR_EL1::ORGN0::WriteBack_ReadAlloc_WriteAlloc_Cacheable
            + TCR_EL1::IRGN0::WriteBack_ReadAlloc_WriteAlloc_Cacheable
            + ips
            + TCR_EL1::T1SZ.val(25)
            + TCR_EL1::SH1::Inner
            + TCR_EL1::ORGN1::WriteBack_ReadAlloc_WriteAlloc_Cacheable
            + TCR_EL1::IRGN1::WriteBack_ReadAlloc_WriteAlloc_Cacheable
            + TCR_EL1::EPD1::CLEAR
            + TCR_EL1::TG1::KiB_4,
    );

    CFG.mair.store(MAIR_EL1.get(), Ordering::Relaxed);
    CFG.tcr.store(TCR_EL1.get(), Ordering::Relaxed);
    CFG.root.store(root, Ordering::Relaxed);
    CFG.ttbr1.store(root, Ordering::Relaxed);
    unsafe { asm!("dsb ish", options(nostack)) };
}

pub unsafe fn activate() {
    let mair = CFG.mair.load(Ordering::Relaxed);
    let tcr = CFG.tcr.load(Ordering::Relaxed);
    let root = CFG.root.load(Ordering::Relaxed);
    let ttbr1 = CFG.ttbr1.load(Ordering::Relaxed);
    assert!(tcr != 0 && root != 0, "mmu::activate() before mmu::init()");

    MAIR_EL1.set(mair);
    TCR_EL1.set(tcr);
    TTBR0_EL1.set(root);
    TTBR1_EL1.set(ttbr1);
    barrier::isb(barrier::SY);

    unsafe { asm!("tlbi vmalle1", "ic iallu", "dsb nsh", options(nostack)) };
    barrier::isb(barrier::SY);

    SCTLR_EL1.set(SCTLR_BASE | SCTLR_M);
    barrier::isb(barrier::SY);
    SCTLR_EL1.set(SCTLR_BASE | SCTLR_M | SCTLR_C);
    barrier::isb(barrier::SY);
    SCTLR_EL1.set(SCTLR_BASE | SCTLR_M | SCTLR_C | SCTLR_I);
    barrier::isb(barrier::SY);
    SCTLR_EL1.set(SCTLR_BASE | SCTLR_M | SCTLR_C | SCTLR_I | SCTLR_WXN);
    barrier::isb(barrier::SY);
}

pub fn is_active() -> bool {
    SCTLR_EL1.get() == (SCTLR_BASE | SCTLR_M | SCTLR_C | SCTLR_I | SCTLR_WXN)
}

pub fn audit_wx(root: u64) {
    walk(root, false, &mut |va, size, d| {
        assert!(
            !(d & AP_RO == 0 && d & PXN == 0),
            "W+X mapping at {va:#x} (+{size:#x})"
        );
    });
}

pub fn clean_dcache_range(start: usize, len: usize) {
    let ctr: u64;
    unsafe {
        asm!("mrs {}, ctr_el0", out(reg) ctr, options(nomem, nostack, preserves_flags));
    }
    let line = 4usize << ((ctr >> 16) & 0xf); // DminLine
    let end = start + len;
    let mut p = start & !(line - 1);
    while p < end {
        unsafe { asm!("dc cvac, {}", in(reg) p, options(nostack)) };
        p += line;
    }
    unsafe { asm!("dsb ish", options(nostack)) };
}

pub fn publish_for_secondaries() {
    clean_dcache_range(
        &CFG as *const MmuCfg as usize,
        core::mem::size_of::<MmuCfg>(),
    );
}
