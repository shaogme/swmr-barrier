# swmr-barrier

Explicit heavy/light memory barriers for single-writer, multi-reader protocols. The default crate is `no_std`; the optional `loom` feature substitutes modeled full fences. [简体中文](https://github.com/shaogme/swmr-barrier/blob/main/README_CN.md)

## Choose a backend before starting readers

| Backend | Reader: `light()` | Writer: `try_heavy()` |
| --- | --- | --- |
| `Portable` | Full sequentially consistent fence | Full sequentially consistent fence; always `Ok(())` |
| `Accelerated` | Compiler fence only; no backend load or dispatch on the concrete path | OS barrier; returns an error if a Linux call fails |

`Accelerated::try_init()` discovers support at runtime. Linux prefers private expedited `membarrier` with registration and falls back during initialization to the global command (formerly named shared) if available. Windows looks up `FlushProcessWriteBuffers` (which returns no status). Other targets and Loom return `BarrierError::Unsupported`. There is no load-time constructor or mutable global backend selection.

Keep the entire protocol on the same selected backend. The following example selects once and then passes a concrete backend into a generic service. The barrier calls in the body only illustrate the API; a real service also needs a valid synchronization protocol.

```rust
use swmr_barrier::{Accelerated, Backend, BarrierError, Portable};

fn run<B: Backend>(barrier: B) -> Result<(), BarrierError> {
    // Reader loop: place this at the protocol's reader-side barrier.
    barrier.light();
    // Writer: check success before relying on the cross-thread barrier.
    barrier.try_heavy()?;
    Ok(())
}

fn start() -> Result<(), BarrierError> {
    match Accelerated::try_init() {
        Ok(backend) => run(backend),
        Err(_) => run(Portable),
    }
}

fn main() -> Result<(), BarrierError> {
    start()
}
```

Use `Portable` directly if you want a single non-generic field and don't need acceleration. For ad hoc calls through a runtime-selected enum, each call still pays dispatch; match outside the read loop or batch to avoid it. Separate concrete backends can increase code size.

## Errors and migration from 0.1

- Replace the old free functions with `backend.light()` and `backend.try_heavy()`. Replace `is_accelerated()` with the result of explicit initialization.
- Falling back to `Portable` at startup is fine, before any readers are admitted. Do not swap modes on live readers without a protocol that proves the transition safe.
- **A failed accelerated heavy call is not a successful barrier.** Do not proceed with dependent reclamation or publication after an error. For example, keep retired objects and propagate the error. A writer-local fence cannot stand in for the OS operation while readers still use only compiler fences.
- The light path does not emit a hardware fence in accelerated mode. Safe concurrent memory access still requires a valid protocol with appropriate atomic operations and lifetimes. Loom tests model only the portable fences, not kernel behavior.

References: [Linux membarrier](https://docs.kernel.org/scheduler/membarrier.html), [Windows FlushProcessWriteBuffers](https://learn.microsoft.com/en-us/windows/win32/api/processthreadsapi/nf-processthreadsapi-flushprocesswritebuffers), [Rust compiler_fence](https://doc.rust-lang.org/core/sync/atomic/fn.compiler_fence.html).
