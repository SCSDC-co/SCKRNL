use core::arch::asm;

use crate::sync::IrqLock;

static ASID_ALLOC: IrqLock<ASIDAllocator> = IrqLock::new(ASIDAllocator::new());

const MAX_ASIDS: usize = 256;

const _: () = {
    assert!(MAX_ASIDS % 64 == 0, "MAX_ASIDS must be divisible by 64");
};

struct ASIDAllocator {
    used: [u64; MAX_ASIDS / 64],
}

impl ASIDAllocator {
    const fn new() -> Self {
        let mut used = [0u64; MAX_ASIDS / 64];
        used[0] = 1;

        ASIDAllocator { used }
    }

    pub fn alloc(&mut self) -> Option<u16> {
        for (w, word) in self.used.iter_mut().enumerate() {
            if *word != u64::MAX {
                let bit = (!*word).trailing_zeros() as usize;
                *word |= 1 << bit;
                return Some((w * 64 + bit) as u16);
            }
        }
        None
    }

    pub fn free(&mut self, asid: u16) {
        let pos = asid as usize;
        assert_eq!((self.used[pos / 64] >> (pos % 64)) & 1, 1);
        assert_ne!(asid, 0);
        assert!(pos < MAX_ASIDS);

        self.used[pos / 64] &= !(1u64 << pos);
    }
}

pub fn alloc_asid() -> Option<u16> {
    ASID_ALLOC.with(|a| a.alloc())
}

pub fn free_asid(asid: u16) {
    let pos = asid as usize;
    assert_ne!(asid, 0);
    assert!(pos < MAX_ASIDS);

    unsafe {
        asm!(
            "dsb ishst",
            "tlbi aside1is, {x}",
            "dsb ish",
            "isb",
            x = in(reg) (asid as u64) << 48,
            options(nostack),
        );
    }

    ASID_ALLOC.with(|a| a.free(asid))
}
