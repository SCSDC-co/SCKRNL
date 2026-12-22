pub const VA_BITS: u32 = 39;

pub const USER_VA_END: u64 = 1 << VA_BITS;
pub const HIGH_BASE: u64 = 0u64.wrapping_sub(1 << VA_BITS);

pub const PHYS_OFFSET: u64 = HIGH_BASE;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub struct PhysAddr(pub u64);

impl PhysAddr {
    pub fn to_virt<T>(self) -> *mut T {
        (self.0 + PHYS_OFFSET) as *mut T
    }

    pub fn from_virt<T>(p: *const T) -> Self {
        PhysAddr(p as u64 - PHYS_OFFSET)
    }
}
