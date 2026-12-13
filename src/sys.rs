#[cfg(not(swmr_loom))]
use core::sync::atomic::{Ordering::SeqCst, fence};
#[cfg(swmr_loom)]
use loom::sync::atomic::{Ordering::SeqCst, fence};

#[inline]
pub(crate) fn full_fence() {
    fence(SeqCst);
}

#[cfg(all(not(swmr_loom), target_os = "linux"))]
mod os {
    use crate::{AcceleratedKind, BarrierError, InitPolicy, ProbeError};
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
        pub(crate) fn probe(
            policy: InitPolicy,
            private_failure: &mut Option<ProbeError>,
        ) -> Result<Self, ProbeError> {
            Self::select(policy, private_failure, call)
        }

        fn select(
            policy: InitPolicy,
            private_failure: &mut Option<ProbeError>,
            mut syscall: impl FnMut(c_int) -> Result<c_long, i32>,
        ) -> Result<Self, ProbeError> {
            let mask = syscall(QUERY).map_err(ProbeError::Query)? as c_int;
            let global = mask & GLOBAL != 0;
            let allow_global = global && policy == InitPolicy::AllowGlobal;

            if mask & PRIVATE_EXPEDITED != 0 {
                // Registration is process-wide and may be repeated. A successful
                // registration does not imply the barrier itself is permitted.
                let trial = syscall(REGISTER_PRIVATE_EXPEDITED)
                    .map_err(ProbeError::PrivateRegistration)
                    .and_then(|_| syscall(PRIVATE_EXPEDITED).map_err(ProbeError::PrivateTrial));
                match trial {
                    Ok(_) => {
                        return Ok(Self {
                            command: PRIVATE_EXPEDITED,
                        });
                    }
                    Err(error) if allow_global => *private_failure = Some(error),
                    Err(error) => return Err(error),
                }
            }

            if allow_global {
                syscall(GLOBAL).map_err(ProbeError::GlobalTrial)?;
                Ok(Self { command: GLOBAL })
            } else if global {
                Err(ProbeError::GlobalDisallowed)
            } else {
                Err(ProbeError::Unsupported)
            }
        }

        pub(crate) fn kind(&self) -> AcceleratedKind {
            match self.command {
                PRIVATE_EXPEDITED => AcceleratedKind::LinuxPrivateExpedited,
                GLOBAL => AcceleratedKind::LinuxGlobal,
                _ => unreachable!("only validated commands can be selected"),
            }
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
            Accelerated, AcceleratedKind, BarrierError, GLOBAL,
            InitPolicy::{self, AllowGlobal, ProcessOnly},
            PRIVATE_EXPEDITED, ProbeError, QUERY, REGISTER_PRIVATE_EXPEDITED, c_int, c_long,
        };
        use libc::{ENOMEM, ENOSYS, EPERM};

        const BOTH: c_long = (PRIVATE_EXPEDITED | GLOBAL) as c_long;

        fn select(
            policy: InitPolicy,
            steps: &[(c_int, Result<c_long, i32>)],
        ) -> (Result<Accelerated, ProbeError>, Option<ProbeError>) {
            let mut steps = steps.iter();
            let mut prior = None;
            let result = Accelerated::select(policy, &mut prior, |command| {
                let (expected, response) = steps.next().expect("unexpected syscall");
                assert_eq!(command, *expected);
                *response
            });
            assert!(steps.next().is_none());
            (result, prior)
        }

        #[test]
        fn runtime_failure_preserves_private_selection() {
            for policy in [AllowGlobal, ProcessOnly] {
                let (result, prior) = select(
                    policy,
                    &[
                        (QUERY, Ok(BOTH)),
                        (REGISTER_PRIVATE_EXPEDITED, Ok(0)),
                        (PRIVATE_EXPEDITED, Ok(0)),
                    ],
                );
                let backend = result.unwrap();
                assert!(prior.is_none());
                assert_eq!(backend.kind(), AcceleratedKind::LinuxPrivateExpedited);
                assert_eq!(
                    backend.heavy_with(|command| {
                        assert_eq!(command, PRIVATE_EXPEDITED);
                        Err(ENOMEM)
                    }),
                    Err(BarrierError::HeavyBarrierFailed(ENOMEM))
                );
                backend
                    .heavy_with(|command| {
                        assert_eq!(command, PRIVATE_EXPEDITED);
                        Ok(0)
                    })
                    .unwrap();
            }
        }

        #[test]
        fn process_only_never_trials_global() {
            let (result, _) = select(ProcessOnly, &[(QUERY, Ok(GLOBAL.into()))]);
            assert_eq!(result.unwrap_err(), ProbeError::GlobalDisallowed);
            for (steps, error) in [
                (
                    &[(QUERY, Ok(BOTH)), (REGISTER_PRIVATE_EXPEDITED, Err(EPERM))][..],
                    ProbeError::PrivateRegistration(EPERM),
                ),
                (
                    &[
                        (QUERY, Ok(BOTH)),
                        (REGISTER_PRIVATE_EXPEDITED, Ok(0)),
                        (PRIVATE_EXPEDITED, Err(ENOMEM)),
                    ][..],
                    ProbeError::PrivateTrial(ENOMEM),
                ),
            ] {
                let (result, prior) = select(ProcessOnly, steps);
                assert_eq!(result.unwrap_err(), error);
                assert!(prior.is_none());
            }
        }

        #[test]
        fn fallback_keeps_both_causes() {
            for global in [Ok(0), Err(ENOMEM)] {
                for (steps, failure) in [
                    (&[(QUERY, Ok(GLOBAL.into())), (GLOBAL, global)][..], None),
                    (
                        &[
                            (QUERY, Ok(BOTH)),
                            (REGISTER_PRIVATE_EXPEDITED, Err(EPERM)),
                            (GLOBAL, global),
                        ][..],
                        Some(ProbeError::PrivateRegistration(EPERM)),
                    ),
                    (
                        &[
                            (QUERY, Ok(BOTH)),
                            (REGISTER_PRIVATE_EXPEDITED, Ok(0)),
                            (PRIVATE_EXPEDITED, Err(EPERM)),
                            (GLOBAL, global),
                        ][..],
                        Some(ProbeError::PrivateTrial(EPERM)),
                    ),
                ] {
                    let (result, prior) = select(InitPolicy::default(), steps);
                    assert_eq!(prior, failure);
                    assert_eq!(
                        result.map(|backend| backend.kind()),
                        global
                            .map(|_| AcceleratedKind::LinuxGlobal)
                            .map_err(ProbeError::GlobalTrial)
                    );
                }
            }
        }

        #[test]
        fn original_error_mapping_is_preserved() {
            for (steps, error) in [
                (&[(QUERY, Ok(0))][..], BarrierError::Unsupported),
                (
                    &[(QUERY, Err(ENOSYS))][..],
                    BarrierError::QueryFailed(ENOSYS),
                ),
                (
                    &[
                        (QUERY, Ok(PRIVATE_EXPEDITED.into())),
                        (REGISTER_PRIVATE_EXPEDITED, Err(EPERM)),
                    ][..],
                    BarrierError::RegistrationFailed(EPERM),
                ),
                (
                    &[(QUERY, Ok(GLOBAL.into())), (GLOBAL, Err(EPERM))][..],
                    BarrierError::HeavyBarrierFailed(EPERM),
                ),
            ] {
                assert_eq!(
                    BarrierError::from(select(AllowGlobal, steps).0.unwrap_err()),
                    error
                );
            }
        }
    }
}

#[cfg(all(not(swmr_loom), target_os = "windows"))]
mod os {
    use crate::{AcceleratedKind, BarrierError, InitPolicy, ProbeError};
    use core::mem::transmute;
    use windows_sys::Win32::{
        Foundation::GetLastError,
        System::LibraryLoader::{GetModuleHandleA, GetProcAddress},
    };

    type Flush = unsafe extern "system" fn();

    #[derive(Clone, Copy, Debug)]
    pub(crate) struct Accelerated {
        flush: Flush,
    }

    impl Accelerated {
        pub(crate) fn probe(
            _policy: InitPolicy,
            _private_failure: &mut Option<ProbeError>,
        ) -> Result<Self, ProbeError> {
            // SAFETY: kernel32 is loaded for the lifetime of the process. Both
            // names are NUL-terminated and the export is resolved by exact name.
            let export = unsafe {
                let kernel32 = GetModuleHandleA(c"kernel32.dll".as_ptr().cast());
                if kernel32.is_null() {
                    return Err(ProbeError::WindowsModule(GetLastError()));
                }
                let Some(export) =
                    GetProcAddress(kernel32, c"FlushProcessWriteBuffers".as_ptr().cast())
                else {
                    return Err(ProbeError::WindowsExport(GetLastError()));
                };
                export
            };
            // SAFETY: FlushProcessWriteBuffers has the system ABI, no parameters,
            // and a void return value. GetProcAddress erases that signature.
            let flush = unsafe { transmute::<unsafe extern "system" fn() -> isize, Flush>(export) };
            Ok(Self { flush })
        }

        pub(crate) fn kind(&self) -> AcceleratedKind {
            AcceleratedKind::WindowsFlushProcessWriteBuffers
        }

        pub(crate) fn try_heavy(&self) -> Result<(), BarrierError> {
            // SAFETY: initialized from the kernel32 export; its API returns void.
            unsafe { (self.flush)() };
            Ok(())
        }
    }
}

#[cfg(any(swmr_loom, not(any(target_os = "linux", target_os = "windows"))))]
mod os {
    use crate::{AcceleratedKind, BarrierError, InitPolicy, ProbeError};

    #[derive(Clone, Copy, Debug)]
    pub(crate) enum Accelerated {}

    impl Accelerated {
        pub(crate) fn probe(
            _policy: InitPolicy,
            _private_failure: &mut Option<ProbeError>,
        ) -> Result<Self, ProbeError> {
            Err(ProbeError::Unsupported)
        }

        pub(crate) fn kind(&self) -> AcceleratedKind {
            match *self {}
        }

        pub(crate) fn try_heavy(&self) -> Result<(), BarrierError> {
            match *self {}
        }
    }
}

pub(crate) use os::Accelerated;
