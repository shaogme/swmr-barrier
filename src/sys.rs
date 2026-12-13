use crate::BarrierError;
#[cfg(not(feature = "loom"))]
use core::sync::atomic::{Ordering::SeqCst, fence};
#[cfg(feature = "loom")]
use loom::sync::atomic::{Ordering::SeqCst, fence};

#[inline]
pub(crate) fn full_fence() {
    fence(SeqCst);
}

#[cfg(all(not(feature = "loom"), target_os = "linux"))]
mod os {
    use super::BarrierError;
    use libc::{__errno_location, SYS_membarrier, c_int, c_long, syscall};

    const QUERY: c_int = 0;
    // MEMBARRIER_CMD_GLOBAL was originally named MEMBARRIER_CMD_SHARED.
    const GLOBAL: c_int = 1;
    const PRIVATE_EXPEDITED: c_int = 8;
    const REGISTER_PRIVATE_EXPEDITED: c_int = 16;

    fn call(command: c_int) -> Result<c_long, i32> {
        // SAFETY: the syscall takes three integer arguments and no pointers.
        let rc = unsafe { syscall(SYS_membarrier, command, 0 as c_int, 0 as c_int) };
        if rc == -1 {
            // SAFETY: libc supplies a valid thread-local errno pointer.
            Err(unsafe { *__errno_location() })
        } else {
            Ok(rc)
        }
    }

    #[derive(Clone, Copy, Debug)]
    pub(crate) struct Accelerated {
        command: c_int,
    }

    impl Accelerated {
        pub(crate) fn try_init() -> Result<Self, BarrierError> {
            Self::select(call)
        }

        fn select(
            mut syscall: impl FnMut(c_int) -> Result<c_long, i32>,
        ) -> Result<Self, BarrierError> {
            let mask = syscall(QUERY).map_err(BarrierError::QueryFailed)? as c_int;
            let mut error = BarrierError::Unsupported;

            if mask & PRIVATE_EXPEDITED != 0 {
                // Registration is process-wide and may be repeated. Also try
                // the command itself: a sandbox may permit query/registration
                // without permitting the barrier command.
                match syscall(REGISTER_PRIVATE_EXPEDITED) {
                    Ok(_) => match syscall(PRIVATE_EXPEDITED) {
                        Ok(_) => {
                            return Ok(Self {
                                command: PRIVATE_EXPEDITED,
                            });
                        }
                        Err(errno) => error = BarrierError::HeavyBarrierFailed(errno),
                    },
                    Err(errno) => error = BarrierError::RegistrationFailed(errno),
                }
            }

            if mask & GLOBAL != 0 {
                syscall(GLOBAL).map_err(BarrierError::HeavyBarrierFailed)?;
                return Ok(Self { command: GLOBAL });
            }

            Err(error)
        }

        pub(crate) fn try_heavy(&self) -> Result<(), BarrierError> {
            self.heavy_with(call)
        }

        fn heavy_with(
            &self,
            syscall: impl FnOnce(c_int) -> Result<c_long, i32>,
        ) -> Result<(), BarrierError> {
            syscall(self.command)
                .map(|_| ())
                .map_err(BarrierError::HeavyBarrierFailed)
        }
    }

    #[cfg(test)]
    mod tests {
        use super::{
            Accelerated, BarrierError, GLOBAL, PRIVATE_EXPEDITED, QUERY,
            REGISTER_PRIVATE_EXPEDITED, c_int, c_long,
        };
        use libc::{ENOSYS, EPERM};

        fn select(steps: &[(c_int, Result<c_long, i32>)]) -> Result<Accelerated, BarrierError> {
            let mut steps = steps.iter();
            let result = Accelerated::select(|command| {
                let (expected, response) = steps.next().expect("unexpected syscall");
                assert_eq!(command, *expected);
                *response
            });
            assert!(steps.next().is_none());
            result
        }

        #[test]
        fn private_selected_and_execution_error_propagated() {
            let backend = select(&[
                (QUERY, Ok((PRIVATE_EXPEDITED | GLOBAL).into())),
                (REGISTER_PRIVATE_EXPEDITED, Ok(0)),
                (PRIVATE_EXPEDITED, Ok(0)),
            ])
            .unwrap();
            assert_eq!(backend.command, PRIVATE_EXPEDITED);
            assert_eq!(
                backend.heavy_with(|command| {
                    assert_eq!(command, PRIVATE_EXPEDITED);
                    Err(EPERM)
                }),
                Err(BarrierError::HeavyBarrierFailed(EPERM))
            );
        }

        #[test]
        fn global_only_and_private_denial_fall_back_during_init() {
            for steps in [
                &[(QUERY, Ok(GLOBAL.into())), (GLOBAL, Ok(0))][..],
                &[
                    (QUERY, Ok((PRIVATE_EXPEDITED | GLOBAL).into())),
                    (REGISTER_PRIVATE_EXPEDITED, Err(EPERM)),
                    (GLOBAL, Ok(0)),
                ],
                &[
                    (QUERY, Ok((PRIVATE_EXPEDITED | GLOBAL).into())),
                    (REGISTER_PRIVATE_EXPEDITED, Ok(0)),
                    (PRIVATE_EXPEDITED, Err(EPERM)),
                    (GLOBAL, Ok(0)),
                ],
            ] {
                assert_eq!(select(steps).unwrap().command, GLOBAL);
            }
        }

        #[test]
        fn init_reports_no_backend_and_os_errors() {
            assert_eq!(
                select(&[(QUERY, Ok(0))]).unwrap_err(),
                BarrierError::Unsupported
            );
            assert_eq!(
                select(&[(QUERY, Err(ENOSYS))]).unwrap_err(),
                BarrierError::QueryFailed(ENOSYS)
            );
            assert_eq!(
                select(&[
                    (QUERY, Ok(PRIVATE_EXPEDITED.into())),
                    (REGISTER_PRIVATE_EXPEDITED, Err(EPERM)),
                ])
                .unwrap_err(),
                BarrierError::RegistrationFailed(EPERM)
            );
            assert_eq!(
                select(&[(QUERY, Ok(GLOBAL.into())), (GLOBAL, Err(EPERM))]).unwrap_err(),
                BarrierError::HeavyBarrierFailed(EPERM)
            );
        }
    }
}

#[cfg(all(not(feature = "loom"), target_os = "windows"))]
mod os {
    use super::BarrierError;
    use core::mem::transmute;
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleA, GetProcAddress};

    type Flush = unsafe extern "system" fn();

    #[derive(Clone, Copy, Debug)]
    pub(crate) struct Accelerated {
        flush: Flush,
    }

    impl Accelerated {
        pub(crate) fn try_init() -> Result<Self, BarrierError> {
            // SAFETY: kernel32 is loaded for the lifetime of the process. Both
            // names are NUL-terminated and the export is resolved by exact name.
            let export = unsafe {
                let kernel32 = GetModuleHandleA(c"kernel32.dll".as_ptr().cast());
                if kernel32.is_null() {
                    return Err(BarrierError::Unsupported);
                }
                GetProcAddress(kernel32, c"FlushProcessWriteBuffers".as_ptr().cast())
            }
            .ok_or(BarrierError::Unsupported)?;
            // SAFETY: FlushProcessWriteBuffers has the system ABI, no parameters,
            // and a void return value. GetProcAddress erases that signature.
            let flush = unsafe { transmute::<unsafe extern "system" fn() -> isize, Flush>(export) };
            Ok(Self { flush })
        }

        pub(crate) fn try_heavy(&self) -> Result<(), BarrierError> {
            // SAFETY: initialized from the kernel32 export; its API returns void.
            unsafe { (self.flush)() };
            Ok(())
        }
    }
}

#[cfg(any(feature = "loom", not(any(target_os = "linux", target_os = "windows"))))]
mod os {
    use super::BarrierError;

    #[derive(Clone, Copy, Debug)]
    pub(crate) enum Accelerated {}

    impl Accelerated {
        pub(crate) fn try_init() -> Result<Self, BarrierError> {
            Err(BarrierError::Unsupported)
        }

        pub(crate) fn try_heavy(&self) -> Result<(), BarrierError> {
            match *self {}
        }
    }
}

pub(crate) use os::Accelerated;
