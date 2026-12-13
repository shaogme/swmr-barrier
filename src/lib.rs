#![cfg_attr(not(feature = "loom"), doc = include_str!("../README.md"))]
#![cfg_attr(
    feature = "loom",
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
    /// No supported accelerated backend is available.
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
pub trait Backend: Sealed + Send + Sync {
    /// Execute the reader-side barrier.
    fn light(&self);

    /// Execute the writer-side barrier, returning an error if it could not run.
    fn try_heavy(&self) -> Result<(), BarrierError>;
}

/// Full sequentially consistent fences on both sides, without OS probing.
///
/// With the `loom` feature, this uses Loom's modeled fences.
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
    ///
    /// Call this outside the hot path. If it fails, choose [`Portable`] before
    /// admitting readers, or return the error. Success does not guarantee
    /// future heavy calls will succeed. Acceleration is unavailable with Loom.
    pub fn try_init() -> Result<Self, BarrierError> {
        Ok(Self {
            os: OsAccelerated::try_init()?,
        })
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
