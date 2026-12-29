use abi::{
    SysError,
    handle::{Handle, Rights},
};
use alloc::vec::Vec;

pub const MAX_HANDLES: usize = 2048;

const _: () = assert!(MAX_HANDLES <= 1 << 16);

pub(crate) struct Slot<T> {
    pub(crate) generation: u16,
    pub(crate) entry: Option<(T, Rights)>,
}

pub struct HandleTable<T> {
    pub(crate) slots: Vec<Slot<T>>,
}

impl<T> HandleTable<T> {
    pub const fn new() -> Self {
        Self { slots: Vec::new() }
    }

    pub fn insert(&mut self, object: T, rights: Rights) -> Result<Handle, SysError> {
        let index = match self.slots.iter().position(|s| s.entry.is_none()) {
            Some(i) => i,
            None => {
                if self.slots.len() >= MAX_HANDLES {
                    return Err(SysError::TableFull);
                }
                self.slots.try_reserve(1).map_err(|_| SysError::TableFull)?;
                self.slots.push(Slot {
                    generation: 1,
                    entry: None,
                });
                self.slots.len() - 1
            }
        };
        let slot = &mut self.slots[index];
        slot.entry = Some((object, rights));
        Ok(Handle::new(index as u16, slot.generation))
    }

    pub fn get(&self, handle: Handle, needed: Rights) -> Result<&T, SysError> {
        let index = self.lookup(handle)?;
        let (object, rights) = self.slots[index]
            .entry
            .as_ref()
            .ok_or(SysError::BadHandle)?;

        if !rights.contains(needed) {
            return Err(SysError::AccessDenied);
        }
        Ok(object)
    }

    pub fn remove(&mut self, handle: Handle) -> Result<(T, Rights), SysError> {
        let index = self.lookup(handle)?;
        let slot = &mut self.slots[index];
        let entry = slot.entry.take().ok_or(SysError::BadHandle)?;

        slot.generation = if slot.generation >= 0x7FFF {
            1
        } else {
            slot.generation + 1
        };

        Ok(entry)
    }

    fn lookup(&self, handle: Handle) -> Result<usize, SysError> {
        let index = handle.index();
        let slot = self.slots.get(index).ok_or(SysError::BadHandle)?;

        if slot.entry.is_none() || slot.generation != handle.generation() {
            return Err(SysError::BadHandle);
        }
        Ok(index)
    }
}

impl<T: Clone> HandleTable<T> {
    pub fn duplicate(&mut self, handle: Handle, rights: Rights) -> Result<Handle, SysError> {
        let index = self.lookup(handle)?;

        let value = {
            let slot = &self.slots[index];
            let entry = slot.entry.as_ref().ok_or(SysError::BadHandle)?;

            if !entry.1.contains(Rights::DUPLICATE) || !entry.1.contains(rights) {
                return Err(SysError::AccessDenied);
            }

            entry.0.clone()
        };

        self.insert(value, rights)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RW: Rights = Rights::READ.union(Rights::WRITE);
    const R_DUP: Rights = Rights::READ.union(Rights::DUPLICATE);
    const RW_DUP: Rights = RW.union(Rights::DUPLICATE);

    #[test]
    fn stale_after_reuse() {
        let mut t: HandleTable<u32> = HandleTable::new();
        let a = t.insert(1, RW_DUP).unwrap();
        assert_eq!(t.remove(a), Ok((1, RW_DUP)));
        assert_eq!(t.remove(a), Err(SysError::BadHandle));
        let b = t.insert(2, RW_DUP).unwrap();
        assert_eq!(t.get(a, Rights::NONE), Err(SysError::BadHandle));
        assert_eq!(t.get(b, RW), Ok(&2));
    }
    #[test]
    fn garbage_and_rights() {
        let mut t: HandleTable<u32> = HandleTable::new();
        for raw in [0, 1, 0x1_0000, 0xFFFF, u32::MAX] {
            assert_eq!(
                t.get(Handle::from_raw(raw), Rights::NONE),
                Err(SysError::BadHandle)
            );
        }
        let a = t.insert(1, Rights::READ).unwrap();
        assert_eq!(t.get(a, Rights::WRITE), Err(SysError::AccessDenied));
        assert_eq!(t.duplicate(a, Rights::READ), Err(SysError::AccessDenied));
        let b = t.insert(2, RW_DUP).unwrap();
        assert!(t.duplicate(b, RW_DUP).is_ok());
        assert_eq!(
            t.duplicate(b, RW_DUP.union(Rights::TRANSFER)),
            Err(SysError::AccessDenied)
        );
    }
    #[test]
    fn full() {
        let mut t: HandleTable<u32> = HandleTable::new();
        for i in 0..MAX_HANDLES {
            t.insert(i as u32, RW_DUP).unwrap();
        }
        assert_eq!(t.insert(0, RW_DUP), Err(SysError::TableFull));
    }

    #[test]
    fn closing_the_original_keeps_the_duplicate() {
        let mut table: HandleTable<u32> = HandleTable::new();
        let original = table.insert(42, R_DUP).unwrap();
        let copy = table.duplicate(original, Rights::READ).unwrap();
        assert_ne!(original, copy);

        table.remove(original).unwrap();

        assert_eq!(table.get(original, Rights::NONE), Err(SysError::BadHandle));
        assert_eq!(table.get(copy, Rights::READ), Ok(&42));
    }

    #[test]
    fn generation_wraps_to_one() {
        let mut table: HandleTable<u32> = HandleTable::new();
        let first = table.insert(1, R_DUP).unwrap();
        table.remove(first).unwrap();

        table.slots[0].generation = 0x7FFF;
        let last = table.insert(2, R_DUP).unwrap();
        assert_eq!(last.generation(), 0x7FFF);
        table.remove(last).unwrap();

        let wrapped = table.insert(3, R_DUP).unwrap();
        assert_eq!(wrapped.index(), 0);
        assert_eq!(wrapped.generation(), 1);
        assert_eq!(wrapped.raw() >> 31, 0); // top bit stays clear
        assert_eq!(table.get(last, Rights::NONE), Err(SysError::BadHandle));
    }
}
