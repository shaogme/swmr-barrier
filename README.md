# swmr-barrier

Explicit heavy/light memory barriers for single-writer, multi-reader protocols. Native builds are `no_std`. Only an explicit `--cfg swmr_loom` build substitutes modeled fences. [简体中文](https://github.com/shaogme/swmr-barrier/blob/main/README_CN.md)

## Choose a backend before starting readers

| Backend | Reader: `light()` | Writer: `try_heavy()` |
| --- | --- | --- |
| `Portable` | Full sequentially consistent fence | Full sequentially consistent fence; always `Ok(())` |
| `Accelerated` | Compiler fence only; no backend load or dispatch on the concrete path | OS barrier; returns an error if a Linux call fails |

`Accelerated::try_init()` discovers support at runtime. Linux prefers private expedited `membarrier` with registration and falls back during initialization to the global command (formerly named shared) if available. Windows looks up `FlushProcessWriteBuffers` (which returns no status). Other targets and explicit model builds return `BarrierError::Unsupported`. There is no load-time constructor or mutable global backend selection.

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

## Selecting scope and inspecting failures

`try_init()` keeps its previous fallback policy. Use `try_init_with(InitPolicy::ProcessOnly)` to **exclude the Linux global command even from the trial**. This policy does not disable Windows' process-scoped operation. To inspect an attempt, use one probe instead of initializing again:

```rust
use swmr_barrier::{Accelerated, InitPolicy};

let report = Accelerated::probe(InitPolicy::ProcessOnly);
match report.result {
    Ok(backend) => println!("selected {:?}", backend.kind()),
    Err(error) => eprintln!("initialization: {error}"),
}
```

With `InitPolicy::AllowGlobal`, `report.private_failure` preserves a private failure preceding a global trial, whether or not that trial succeeded. `ProbeError` distinguishes Linux query, registration and initial execution (errno), and Windows module and export lookup (GetLastError). The simpler constructors still return `BarrierError`. The validated command cannot change at runtime; later Linux failures come from `try_heavy()`, not the probe. Windows performs only a lookup at initialization and its flush has no error result.

## What the pair guarantees

Consider two independent atomic flags, initially zero, each written once. Both threads use the same backend in one process:

| Reader | Writer |
| --- | --- |
| `active.store(1, Release)` | `published.store(1, Release)` |
| `backend.light()` | `backend.try_heavy()?` |
| `published.load(Acquire)` | `active.load(Acquire)` |

After a **successful** heavy call, the loads must not both return zero. The example does not promise the same result for weaker accesses, nor does it prove a complete reclamation algorithm.

* `Portable` uses a Rust `fence(SeqCst)` on both sides.
* An accelerated reader's `compiler_fence` **alone is not inter-thread synchronization**. The pair additionally relies on the compiler preserving the surrounding atomic accesses and on [Linux membarrier](https://man7.org/linux/man-pages/man2/membarrier.2.html) or [Windows FlushProcessWriteBuffers](https://learn.microsoft.com/en-us/windows/win32/api/processthreadsapi/nf-processthreadsapi-flushprocesswritebuffers) ordering the participating threads. Do not treat these calls as arbitrary members of Rust's global SeqCst fence order.
* In a reclamation protocol, `published` represents the new state installed **before** the heavy call. A watermark advanced **after** scanning active readers is a different event. If the barrier fails, skip the dependent scan, watermark advance and frees. Earlier publication is not undone: retry collection, not the write. Registration cannot rule out a subsequent [Linux allocation failure](https://github.com/torvalds/linux/blob/v6.12/kernel/sched/membarrier.c#L299-L341).

## Errors and migration from 0.1

- Replace the old free functions with `backend.light()` and `backend.try_heavy()`. Replace `is_accelerated()` with the result of explicit initialization.
- Falling back to `Portable` at startup is fine, before any readers are admitted. Do not swap modes on live readers without a protocol that proves the transition safe.
- **A failed accelerated heavy call is not a successful barrier.** Do not proceed with dependent reclamation or publication after an error. For example, keep retired objects and propagate the error. A writer-local fence cannot stand in for the OS operation while readers still use only compiler fences.
- The light path does not emit a hardware fence in accelerated mode. Safe concurrent memory access still requires a valid protocol with appropriate atomic operations and lifetimes. Loom tests model only the portable fences, not kernel behavior.

References: [Linux membarrier](https://docs.kernel.org/scheduler/membarrier.html), [Windows FlushProcessWriteBuffers](https://learn.microsoft.com/en-us/windows/win32/api/processthreadsapi/nf-processthreadsapi-flushprocesswritebuffers), [Rust compiler_fence](https://doc.rust-lang.org/core/sync/atomic/fn.compiler_fence.html).

## Native and model tests

```sh
cargo test --locked
# Linux and Windows native stress (requires at least two allowed logical CPUs).
SWMR_STRESS=1 SWMR_REQUIRE_ACCELERATED=1 cargo test --locked --release --test integration_test store_load -- --show-output --test-threads=1
# Use a separate model build for all participating crates.
RUSTFLAGS="--cfg swmr_loom" RUSTDOCFLAGS="--cfg swmr_loom" cargo test --release --locked --test loom_test -- --show-output
```

Since 0.2.2, this crate no longer exposes a Cargo `loom` feature. Remove any `swmr-barrier/loom` forwarding before upgrading. If an older dependency still requests that feature, update it or stay on 0.2.1 until it is updated. Pass `--cfg swmr_loom` to the entire Rust dependency graph. When testing a downstream crate that has its own `loom` feature (such as `swmr-cell` or `smr-swap`), keep enabling that crate’s feature as required. Never combine Loom atomics with unmodeled barriers. Loom checks the portable protocol only. Native stress checks CPU placement and reports the actual OS backend and completed pairs. The Linux 4.9.161 QEMU job is a separate single-vCPU compatibility check, not multicore evidence.

`cargo run --release --locked --example barrier_latency` reports the first initialization, then p50/p99 of repeated probes and steady heavy calls with a peer pinned to a second allowed logical CPU. It defaults to process-only scope; pass `-- --allow-global` to permit potentially expensive global trials. These wall times include timer and scheduling costs, not a throughput guarantee.
