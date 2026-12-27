#![no_std]

pub const DEBUG_WRITE_MAX: usize = 256;

#[repr(u16)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Syscall {
    Yield = 0,
    Exit = 1,
    Wait = 2,
    WaitForWake = 3,
    DebugWrite = 4,
}

impl Syscall {
    pub const fn from_u64(n: u64) -> Result<Self, SysError> {
        match n {
            0 => Ok(Self::Yield),
            1 => Ok(Self::Exit),
            2 => Ok(Self::Wait),
            3 => Ok(Self::WaitForWake),
            4 => Ok(Self::DebugWrite),
            _ => Err(SysError::UnknownSyscall),
        }
    }
}

#[repr(i64)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SysError {
    UnknownSyscall = -1,
    OutOfRange = -2,
    NotMapped = -3,
    AccessDenied = -4,
    UnauthorizedSyscall = -5,
    UnknownError = -4095,
}

impl SysError {
    pub const fn to_ret(self) -> u64 {
        self as i64 as u64
    }

    pub const fn from_ret(ret: i64) -> Self {
        match ret {
            -1 => Self::UnknownSyscall,
            -2 => Self::OutOfRange,
            -3 => Self::NotMapped,
            -4 => Self::AccessDenied,
            -5 => Self::UnauthorizedSyscall,
            _ => Self::UnknownError,
        }
    }

    pub fn check(ret: u64) -> Result<u64, Self> {
        let r = ret as i64;
        if (-4095..0).contains(&r) {
            Err(SysError::from_ret(r))
        } else {
            Ok(ret)
        }
    }
}
