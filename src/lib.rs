#![cfg_attr(not(swmr_loom), doc = include_str!("../README.md"))]
#![cfg_attr(
    swmr_loom,
    doc = "Portable barriers modeled with Loom; call inside a Loom model."
)]
#![no_std]

mod sys;

use core::{
    error::Error,
    fmt::{self, Display, Formatter},
    sync::atomic::{Ordering::SeqCst, compiler_fence},
};
use sealed::Sealed;
use sys::{Accelerated as OsAccelerated, full_fence};

/// Failure to initialize or execute an accelerated barrier.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum BarrierError {
    /// No supported accelerated backend is available under the requested policy.
    Unsupported,
    /// Linux rejected the command used to discover capabilities.
    QueryFailed(i32),
    /// Linux rejected registration of the private expedited command.
    RegistrationFailed(i32),
    /// Linux rejected the selected heavy-barrier command.
    HeavyBarrierFailed(i32),
}

impl Display for BarrierError {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match *self {
            Self::Unsupported => f.write_str("OS-accelerated barriers are unavailable"),
            Self::QueryFailed(errno) => write!(f, "membarrier query failed (errno {errno})"),
            Self::RegistrationFailed(errno) => {
                write!(f, "membarrier registration failed (errno {errno})")
            }
            Self::HeavyBarrierFailed(errno) => {
                write!(f, "membarrier execution failed (errno {errno})")
            }
        }
    }
}

impl Error for BarrierError {}

mod sealed {
    pub trait Sealed {}
}

/// A matched pair of barriers for a reader/writer protocol.
///
/// Use the same selected backend for both sides of a protocol. Barriers alone
/// do not make arbitrary concurrent accesses safe. In particular, a writer
/// must not reclaim memory on the assumption that a failed heavy barrier ran.
///
/// For the store→load pair in the [crate documentation](crate), each side
/// publishes its own atomic with Release before its barrier and observes the
/// peer with Acquire afterwards. On success the two loads must not both miss
/// the other publication. See the platform assumptions there; this is not a
/// claim that accelerated calls join Rust's global sequence of SeqCst fences.
pub trait Backend: Sealed + Send + Sync {
    /// Execute the reader-side barrier.
    fn light(&self);

    /// Execute the writer-side barrier, returning an error if it could not run.
    fn try_heavy(&self) -> Result<(), BarrierError>;
}

/// Full sequentially consistent fences on both sides, without OS probing.
///
/// Only an explicit `--cfg swmr_loom` build uses Loom’s modeled fences.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Portable;

impl Sealed for Portable {}

impl Backend for Portable {
    #[inline]
    fn light(&self) {
        full_fence();
    }

    #[inline]
    fn try_heavy(&self) -> Result<(), BarrierError> {
        full_fence();
        Ok(())
    }
}

/// Scope allowed when selecting an OS barrier at initialization.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
#[non_exhaustive]
pub enum InitPolicy {
    /// Try Linux's system-wide command if private acceleration is unavailable.
    #[default]
    AllowGlobal,
    /// Exclude the global command even from probing. Windows already uses process scope.
    ProcessOnly,
}

/// The exact OS operation selected at initialization.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum AcceleratedKind {
    /// Linux MEMBARRIER_CMD_PRIVATE_EXPEDITED.
    LinuxPrivateExpedited,
    /// Linux MEMBARRIER_CMD_GLOBAL (originally named SHARED).
    LinuxGlobal,
    /// Windows FlushProcessWriteBuffers.
    WindowsFlushProcessWriteBuffers,
}

/// A failed step of an initialization probe, distinct from runtime execution.
/// Linux codes are errno; Windows codes are GetLastError from the lookup.
/// Converting to [`BarrierError`] discards stage information for compatibility.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[non_exhaustive]
pub enum ProbeError {
    /// No supported OS command.
    Unsupported,
    /// Only the global command was advertised, and policy excluded it.
    GlobalDisallowed,
    /// Linux failed to query available commands.
    Query(i32),
    /// Linux rejected private registration.
    PrivateRegistration(i32),
    /// Linux rejected the initial private barrier.
    PrivateTrial(i32),
    /// Linux rejected the initial global barrier.
    GlobalTrial(i32),
    /// Windows could not resolve the kernel32 module.
    WindowsModule(u32),
    /// Windows could not resolve the FlushProcessWriteBuffers export.
    WindowsExport(u32),
}

impl Display for ProbeError {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        write!(f, "barrier probe failed: {self:?}")
    }
}

impl Error for ProbeError {}

impl From<ProbeError> for BarrierError {
    fn from(error: ProbeError) -> Self {
        match error {
            ProbeError::Unsupported
            | ProbeError::GlobalDisallowed
            | ProbeError::WindowsModule(_)
            | ProbeError::WindowsExport(_) => Self::Unsupported,
            ProbeError::Query(code) => Self::QueryFailed(code),
            ProbeError::PrivateRegistration(code) => Self::RegistrationFailed(code),
            ProbeError::PrivateTrial(code) | ProbeError::GlobalTrial(code) => {
                Self::HeavyBarrierFailed(code)
            }
        }
    }
}

/// Allocation-free outcome of a single probe. Reuse the returned backend;
/// probing again may repeat expensive OS operations.
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub struct ProbeReport {
    /// The validated backend or the last error.
    pub result: Result<Accelerated, ProbeError>,
    /// A private failure preceding a global trial, even if that trial succeeded.
    /// When no fallback was tried, the only error is in [`Self::result`].
    pub private_failure: Option<ProbeError>,
}

/// A validated, immutable OS backend. Construct it with [`Self::try_init`].
///
/// The light path only executes a compiler fence. It never reads the selected
/// command or calls through a function pointer. The heavy path performs the
/// OS operation and never silently downgrades to a writer-local fence.
#[derive(Clone, Copy, Debug)]
pub struct Accelerated {
    os: OsAccelerated,
}

impl Accelerated {
    /// Probe, register if needed, and validate an accelerated backend.
    /// This is equivalent to [`Self::try_init_with`] with [`InitPolicy::AllowGlobal`].
    ///
    /// Call this outside the hot path. If it fails, choose [`Portable`] before
    /// admitting readers, or return the error. Success does not guarantee
    /// future heavy calls will succeed. Acceleration is unavailable with Loom.
    pub fn try_init() -> Result<Self, BarrierError> {
        Self::try_init_with(InitPolicy::default())
    }

    /// Initialize under a scope policy. No new command is selected at runtime.
    pub fn try_init_with(policy: InitPolicy) -> Result<Self, BarrierError> {
        Self::probe(policy).result.map_err(Into::into)
    }

    /// As [`Self::try_init_with`], preserving the precise failing steps.
    pub fn probe(policy: InitPolicy) -> ProbeReport {
        let mut private_failure = None;
        let result = OsAccelerated::probe(policy, &mut private_failure).map(|os| Self { os });
        ProbeReport {
            result,
            private_failure,
        }
    }

    /// Inspect the selected operation without re-probing.
    pub fn kind(&self) -> AcceleratedKind {
        self.os.kind()
    }
}

impl Sealed for Accelerated {}

impl Backend for Accelerated {
    #[inline]
    fn light(&self) {
        compiler_fence(SeqCst);
    }

    #[inline]
    fn try_heavy(&self) -> Result<(), BarrierError> {
        compiler_fence(SeqCst);
        let result = self.os.try_heavy();
        compiler_fence(SeqCst);
        result
    }
}
