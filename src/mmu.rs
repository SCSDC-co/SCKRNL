use aarch64_cpu::{asm::barrier, registers::*};
use core::{
    arch::asm,
    sync::atomic::{AtomicU64, Ordering},
};

use crate::{
    __idmap_data_end, __idmap_data_start, __idmap_text_end, __idmap_text_start, __rodata_end,
    __rodata_start, __text_end, __text_start,
    layout::{HIGH_BASE, PhysAddr, VA_BITS},
};

pub(crate) const BLOCK_2M: u64 = 2 << 20;
pub(crate) const PAGE: u64 = 4096;

pub(crate) const ATTR_DEVICE: u64 = 0;
pub(crate) const ATTR_NORMAL: u64 = 1;

pub(crate) const SCTLR_BASE: u64 = 0x30d0_0800;
const SCTLR_M: u64 = 1 << 0;
const SCTLR_C: u64 = 1 << 2;
const SCTLR_I: u64 = 1 << 12;
const SCTLR_WXN: u64 = 1 << 19;

pub(crate) const VALID: u64 = 1 << 0;
pub(crate) const TABLE: u64 = 0b11;

pub(crate) const AF: u64 = 1 << 10;
pub(crate) const SH_INNER: u64 = 0b11 << 8;
pub(crate) const SH_OUTER: u64 = 0b10 << 8;

pub(crate) const PXN: u64 = 1 << 53;
pub(crate) const UXN: u64 = 1 << 54;

const NORMAL_RW: u64 = VALID | (ATTR_NORMAL << 2) | SH_INNER | AF | PXN | UXN;
pub(crate) const DEVICE: u64 = VALID | (ATTR_DEVICE << 2) | SH_OUTER | AF | PXN | UXN;

pub(crate) const PAGE_DESC: u64 = 0b11;
pub(crate) const AP_RO: u64 = 1 << 7;
const NORMAL_PAGE: u64 = PAGE_DESC | (ATTR_NORMAL << 2) | SH_INNER | AF;

const KTEXT: u64 = NORMAL_PAGE | AP_RO | UXN; // RX
const KRODATA: u64 = NORMAL_PAGE | AP_RO | PXN | UXN; // RO
const KDATA: u64 = NORMAL_PAGE | PXN | UXN; // RW

pub(crate) const EARLY_RAM: u64 = VALID | (ATTR_NORMAL << 2) | SH_INNER | AF;

pub(crate) const MAIR: u64 = 0x0044_ff04;
pub(crate) const TCR_BASE: u64 = 0xB519_3519;

pub(crate) const ADDR_MASK: u64 = 0x0000_ffff_ffff_f000;

pub(crate) const NG: u64 = 1 << 11;
pub(crate) const AP_USER: u64 = 1 << 6;

const _: () = {
    assert!(TCR_BASE & 0x3f == (64 - VA_BITS) as u64);
    assert!((TCR_BASE >> 16) & 0x3f == (64 - VA_BITS) as u64);
};

#[repr(C, align(64))]
struct MmuCfg {
    mair: AtomicU64,
    tcr: AtomicU64,
    ttbr0: AtomicU64,
    ttbr1: AtomicU64,
}

static CFG: MmuCfg = MmuCfg {
    mair: AtomicU64::new(0),
    tcr: AtomicU64::new(0),
    ttbr1: AtomicU64::new(0),
    ttbr0: AtomicU64::new(0),
};

#[repr(C, align(4096))]
pub struct Table([u64; 512]);

const MAX_L2: usize = 8;
static EMPTY_MAP: Table = Table([0; 512]);
static mut TTBR1_MAP: Table = Table([0; 512]);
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
        let entry = (&raw mut TTBR1_MAP).cast::<u64>().add(i1);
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
    let range = |a: &u8, b: &u8| PhysAddr::from_virt(a).0..PhysAddr::from_virt(b).0;

    let text = range(unsafe { &__text_start }, unsafe { &__text_end });
    let rodata = range(unsafe { &__rodata_start }, unsafe { &__rodata_end });
    let idmap_text = range(unsafe { &__idmap_text_start }, unsafe { &__idmap_text_end });
    let idmap_data = range(unsafe { &__idmap_data_start }, unsafe { &__idmap_data_end });

    if text.contains(&pa) || idmap_text.contains(&pa) {
        KTEXT
    } else if rodata.contains(&pa) || idmap_data.contains(&pa) {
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

pub unsafe fn build_linear_map(ram: &[Region], devices: &[Region], image: (u64, u64)) -> u64 {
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
    PhysAddr::from_virt(&raw const TTBR1_MAP).0
}

pub unsafe fn init(root: u64) {
    assert!(root % PAGE == 0, "root table is not page-aligned");

    let mut parange: u64;
    unsafe {
        asm!("mrs {}, id_aa64mmfr0_el1", out(reg) parange,
            options(nomem, nostack, preserves_flags));
    }
    parange &= 0b1111;

    let ips = (parange & 0xf).min(5) << 32;
    MAIR_EL1.set(MAIR);
    TCR_EL1.set(TCR_BASE | ips);

    CFG.mair.store(MAIR_EL1.get(), Ordering::Relaxed);
    CFG.tcr.store(TCR_EL1.get(), Ordering::Relaxed);
    CFG.ttbr0.store(
        PhysAddr::from_virt(&raw const EMPTY_MAP).0,
        Ordering::Relaxed,
    );
    CFG.ttbr1.store(root, Ordering::Relaxed);
    unsafe { asm!("dsb ish", options(nostack)) };
}

unsafe extern "C" {
    fn idmap_set_ttbr1(root: u64);
}

pub unsafe fn activate() {
    let mair = CFG.mair.load(Ordering::Relaxed);
    let tcr = CFG.tcr.load(Ordering::Relaxed);
    let root = CFG.ttbr0.load(Ordering::Relaxed);
    let ttbr1 = CFG.ttbr1.load(Ordering::Relaxed);
    assert!(tcr != 0 && root != 0, "mmu::activate() before mmu::init()");

    assert_eq!(
        MAIR_EL1.get(),
        mair,
        "early MAIR differs from the final one"
    );
    assert_eq!(TCR_EL1.get(), tcr, "early TCR differs from the final one");

    unsafe { idmap_set_ttbr1(ttbr1) };
    TTBR0_EL1.set(root);
    barrier::isb(barrier::SY);

    unsafe { asm!("tlbi vmalle1", "dsb nsh", options(nostack)) };
    barrier::isb(barrier::SY);

    SCTLR_EL1.set(SCTLR_EL1.get() | SCTLR_WXN);
    barrier::isb(barrier::SY);
}

pub fn activate_empty_ttbr0() {
    TTBR0_EL1.set(CFG.ttbr0.load(Ordering::Relaxed));
    unsafe { asm!("isb", options(nostack)) };
}

pub fn is_active() -> bool {
    SCTLR_EL1.get() == (SCTLR_BASE | SCTLR_M | SCTLR_C | SCTLR_I | SCTLR_WXN)
}

pub fn audit_wx(root: u64) {
    walk(root, true, &mut |va, size, d| {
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
