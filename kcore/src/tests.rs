use abi::{
    SysError,
    handle::{Handle, Rights},
};

use crate::handle::{HandleTable, MAX_HANDLES};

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

    // jump to the last generation instead of closing 32766 more times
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
