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
