#![no_std]

pub mod handle;

pub const DEBUG_WRITE_MAX: usize = 256;
pub const CHANNEL_MAX_MSG_BYTES: usize = 4096;

macro_rules! sys_errors {
    ($($name:ident = $value:literal,)*) => {
        #[repr(i64)]
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum SysError {
            $($name = $value,)*
            UnknownError = -4095,
        }

        impl SysError {
            pub const fn to_ret(self) -> u64 {
                self as i64 as u64
            }

            pub const fn from_ret(ret: i64) -> Self {
                match ret {
                    $($value => Self::$name,)*
                    _ => Self::UnknownError,
                }
            }
        }
    };
}

macro_rules! syscalls {
    ($($name:ident = $number:literal,)*) => {
        #[repr(u16)]
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        pub enum Syscall {
            $($name = $number,)*
        }

        impl Syscall {
            pub const fn from_u64(n: u64) -> Result<Self, SysError> {
                match n {
                    $($number => Ok(Self::$name),)*
                    _ => Err(SysError::UnknownSyscall),
                }
            }
        }
    };
}

syscalls!(
    Yield = 0,
    Exit = 1,
    Wait = 2,
    WaitForWake = 3,
    DebugWrite = 4,
    HandleDuplicate = 5,
    HandleClose = 6,
    ChannelCreate = 7,
    ChannelSend = 8,
    ChannelReceive = 9,
);

sys_errors! {
    UnknownSyscall = -1,
    OutOfRange = -2,
    NotMapped = -3,
    AccessDenied = -4,
    UnauthorizedSyscall = -5,
    BadHandle = -6,
    TableFull = -7,
    BadArguments = -8,
    WouldBlock = -9,
    ChannelPeerClosed = -10,
    BufferTooSmall = -11,
    OutOfMemory = -12,
}

impl SysError {
    pub fn check(ret: u64) -> Result<u64, Self> {
        let r = ret as i64;
        if (-4095..0).contains(&r) {
            Err(SysError::from_ret(r))
        } else {
            Ok(ret)
        }
    }
}
