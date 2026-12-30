#![allow(dead_code)]
use core::arch::asm;

use aarch64_cpu::registers::{Read, TTBR0_EL1, Write};
use abi::SysError;
use alloc::{collections::BTreeMap, vec::Vec};

use crate::{
    asid_allocator,
    frame_allocator::{self, Frame},
    layout::{PhysAddr, USER_VA_END},
    mmu::{
        ADDR_MASK, AF, AP_RO, AP_USER, ATTR_NORMAL, NG, PAGE, PAGE_DESC, PXN, SH_INNER, TABLE, UXN,
        VALID,
    },
};

#[derive(Clone, Copy)]
enum AccessType {
    Read,
    Write,
    Execute,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum UserPerms {
    R,
    RW,
    RX,
    X,
}

impl UserPerms {
    pub fn writable(self) -> bool {
        matches!(self, UserPerms::RW)
    }

    pub fn executable(self) -> bool {
        matches!(self, UserPerms::RX | UserPerms::X)
    }

    pub fn readable(self) -> bool {
        matches!(self, UserPerms::R | UserPerms::RW | UserPerms::RX)
    }

    pub const ALL: [Self; 4] = [Self::R, Self::RW, Self::RX, Self::X];
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MapError {
    OutOfMemory,
    BlockInTheWay,
    AlreadyMapped,
    OutOfAsids,
    BadAlignment,
    InvalidVA,
}

pub struct MapFailure {
    pub error: MapError,
    pub frame: Frame,
}

#[derive(Debug)]
pub struct AddressSpace {
    root: Option<Frame>,
    asid: u16,
    tables: Vec<Frame>,
    pages: BTreeMap<u64, Frame>,
}

impl AddressSpace {
    // SAFETY
    // table must point to a live 512-entry table owned by `self`.
    unsafe fn next_table(&mut self, table: *mut u64, idx: usize) -> Result<*mut u64, MapError> {
        debug_assert!(idx < 512);
        unsafe {
            let slot = table.add(idx);
            let cur = slot.read();

            if cur & VALID != 0 {
                if cur & 0b10 == 0 {
                    return Err(MapError::BlockInTheWay);
                }
                return Ok(PhysAddr(cur & ADDR_MASK).to_virt());
            }

            self.tables
                .try_reserve(1)
                .map_err(|_| MapError::OutOfMemory)?;

            let frame = frame_allocator::alloc_zeroed_frame().ok_or(MapError::OutOfMemory)?;
            let pa = frame.addr();
            let next: *mut u64 = pa.to_virt();

            core::ptr::write_bytes(next, 0, 512);
            slot.write(pa.0 | TABLE);
            self.tables.push(frame);

            Ok(next)
        }
    }

    pub fn new() -> Result<Self, MapError> {
        let root = frame_allocator::alloc_zeroed_frame().ok_or(MapError::OutOfMemory)?;

        let asid = match asid_allocator::alloc_asid() {
            Some(n) => n,
            None => {
                frame_allocator::free_frame(root);
                return Err(MapError::OutOfAsids);
            }
        };

        Ok(Self {
            root: Some(root),
            asid,
            tables: Vec::new(),
            pages: BTreeMap::new(),
        })
    }

    fn map_inner(&mut self, va: u64, pa: PhysAddr, perms: UserPerms) -> Result<(), MapError> {
        if va >= USER_VA_END {
            return Err(MapError::InvalidVA);
        }

        if va & (PAGE - 1) != 0 {
            return Err(MapError::BadAlignment);
        }

        let i1 = ((va >> 30) & 0x1ff) as usize;
        let i2 = ((va >> 21) & 0x1ff) as usize;
        let i3 = ((va >> 12) & 0x1ff) as usize;

        let root_ptr = self.root.as_ref().unwrap().addr().to_virt::<u64>();

        let l2 = unsafe { self.next_table(root_ptr, i1)? };
        let l3 = unsafe { self.next_table(l2, i2)? };

        let leaf = unsafe { l3.add(i3) };

        unsafe {
            if leaf.read() & VALID != 0 {
                return Err(MapError::AlreadyMapped);
            }
        }

        let desc = user_leaf(pa, perms);

        unsafe {
            leaf.write(desc);
            asm!("dsb ishst", options(nostack));
        };

        Ok(())
    }

    pub fn map(&mut self, va: u64, frame: Frame, perms: UserPerms) -> Result<(), MapFailure> {
        match self.map_inner(va, frame.addr(), perms) {
            Ok(_) => {
                let old = self.pages.insert(va, frame);
                debug_assert!(old.is_none());

                Ok(())
            }
            Err(error) => Err(MapFailure { error, frame }),
        }
    }

    pub fn unmap(&mut self, va: u64) -> Option<Frame> {
        if va % PAGE != 0 {
            return None;
        }

        if !self.pages.contains_key(&va) {
            return None;
        }

        let leaf = self.leaf_slot(va)?;
        unsafe {
            if leaf.read() & VALID == 0 {
                return None;
            }
            leaf.write(0);
            core::arch::asm!(
                "dsb ishst",
                "tlbi vale1is, {x}",
                "dsb ish",
                "isb",
                x = in(reg) ((self.asid as u64) << 48) | (va >> 12),
                options(nostack),
            );
        }
        Some(self.pages.remove(&va).unwrap())
    }

    fn translate(&self, va: u64, write: bool) -> Result<(*mut u8, usize), SysError> {
        if va >= USER_VA_END {
            return Err(SysError::OutOfRange);
        }

        let base = va & !(PAGE - 1);
        let off = (va & (PAGE - 1)) as usize;

        let frame = self.pages.get(&base).ok_or(SysError::NotMapped)?;
        let desc = unsafe { self.leaf_slot(base).ok_or(SysError::NotMapped)?.read() };

        if desc & VALID == 0 {
            return Err(SysError::NotMapped);
        }

        if desc & AP_USER == 0 {
            return Err(SysError::AccessDenied);
        }

        if desc & AP_USER == 0 || (write && desc & AP_RO != 0) {
            return Err(SysError::AccessDenied);
        }

        let ptr = unsafe { frame.addr().to_virt::<u8>().add(off) };
        Ok((ptr as *mut u8, PAGE as usize - off))
    }

    pub fn read_bytes(&self, va: u64, out: &mut [u8]) -> Result<(), SysError> {
        let end = va
            .checked_add(out.len() as u64)
            .ok_or(SysError::OutOfRange)?;
        if end > USER_VA_END {
            return Err(SysError::OutOfRange);
        }

        let mut done = 0;
        while done < out.len() {
            let (src, left) = self.translate(va + done as u64, false)?;
            let n = left.min(out.len() - done);
            unsafe { core::ptr::copy_nonoverlapping(src, out[done..].as_mut_ptr(), n) };
            done += n;
        }
        Ok(())
    }

    pub fn write_bytes(&self, va: u64, data: &[u8]) -> Result<(), SysError> {
        let end = va
            .checked_add(data.len() as u64)
            .ok_or(SysError::OutOfRange)?;
        if end > USER_VA_END {
            return Err(SysError::OutOfRange);
        }

        let mut done = 0;
        while done < data.len() {
            let (dst, left) = self.translate(va + done as u64, true)?;
            let n = left.min(data.len() - done);
            unsafe { core::ptr::copy_nonoverlapping(data[done..].as_ptr(), dst, n) };
            done += n;
        }
        Ok(())
    }

    fn leaf_slot(&self, va: u64) -> Option<*mut u64> {
        let root: *mut u64 = self.root.as_ref().unwrap().addr().to_virt();
        unsafe {
            let l2 = follow(root, ((va >> 30) & 0x1ff) as usize)?;
            let l3 = follow(l2, ((va >> 21) & 0x1ff) as usize)?;
            Some(l3.add(((va >> 12) & 0x1ff) as usize))
        }
    }

    #[cfg(feature = "mmu-tests")]
    pub fn leaf_desc(&self, va: u64) -> Option<u64> {
        self.leaf_slot(va).map(|p| unsafe { p.read() })
    }

    pub fn ttbr0(&self) -> u64 {
        self.root.as_ref().unwrap().addr().0 | ((self.asid as u64) << 48)
    }

    pub fn activate(&self) {
        TTBR0_EL1.set(self.ttbr0());
        unsafe { asm!("isb", options(nostack)) }
    }

    pub fn check_readable(&self, va: u64, len: usize) -> Result<(), SysError> {
        self.check_buffer(va, len, AccessType::Read)
    }

    pub fn check_writable(&self, va: u64, len: usize) -> Result<(), SysError> {
        self.check_buffer(va, len, AccessType::Write)
    }

    pub fn check_executable(&self, va: u64, len: usize) -> Result<(), SysError> {
        self.check_buffer(va, len, AccessType::Execute)
    }

    fn check_buffer(&self, va: u64, len: usize, access: AccessType) -> Result<(), SysError> {
        let end = va.checked_add(len as u64).ok_or(SysError::OutOfRange)?;

        if va >= USER_VA_END || end > USER_VA_END {
            return Err(SysError::OutOfRange);
        }

        let mut current = va;

        loop {
            let base = current & !(PAGE - 1);

            self.pages.get(&base).ok_or(SysError::NotMapped)?;

            let desc = unsafe { self.leaf_slot(base).ok_or(SysError::NotMapped)?.read() };

            if desc & VALID == 0 || desc & AP_USER == 0 {
                return Err(SysError::AccessDenied);
            }

            match access {
                AccessType::Read => {}

                AccessType::Write => {
                    if desc & AP_RO != 0 {
                        return Err(SysError::AccessDenied);
                    }
                }

                AccessType::Execute => {
                    if desc & UXN != 0 {
                        return Err(SysError::AccessDenied);
                    }
                }
            }

            if current >= end || end == current {
                break;
            }

            current = (base + PAGE).min(end);
        }

        Ok(())
    }
}

impl Drop for AddressSpace {
    fn drop(&mut self) {
        debug_assert_ne!(TTBR0_EL1.get() & ADDR_MASK, self.ttbr0() & ADDR_MASK);

        let pages = core::mem::take(&mut self.pages);
        let tables = core::mem::take(&mut self.tables);
        let root = self.root.take();

        for (_, frame) in pages {
            frame_allocator::zero_and_free(frame);
        }

        for frame in tables {
            frame_allocator::zero_and_free(frame);
        }

        frame_allocator::free_frame(root.unwrap());

        asid_allocator::free_asid(self.asid);
    }
}

fn user_leaf(pa: PhysAddr, p: UserPerms) -> u64 {
    let base = PAGE_DESC | (ATTR_NORMAL << 2) | SH_INNER | AF | NG | AP_USER | pa.0;
    match p {
        UserPerms::R => base | AP_RO | PXN | UXN,
        UserPerms::RW => base | PXN | UXN,
        UserPerms::RX => base | AP_RO | PXN,
        UserPerms::X => (base & !AP_USER) | AP_RO | PXN,
    }
}

unsafe fn follow(table: *mut u64, idx: usize) -> Option<*mut u64> {
    let cur = unsafe { table.add(idx).read() };
    (cur & VALID != 0 && cur & 0b10 != 0).then(|| PhysAddr(cur & ADDR_MASK).to_virt())
}
