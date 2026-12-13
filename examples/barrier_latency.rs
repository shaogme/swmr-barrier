//! One runnable peer. Includes Instant overhead; not a throughput benchmark.
//! The first probe is the only potentially cold registration in this process.

#[cfg(all(not(swmr_loom), any(target_os = "linux", target_os = "windows")))]
#[path = "../support/cpus.rs"]
mod cpus;

#[cfg(not(swmr_loom))]
use std::{
    env::args,
    error::Error,
    hint::spin_loop,
    sync::{
        atomic::{AtomicBool, Ordering::Relaxed},
        mpsc::channel,
    },
    thread,
    time::Instant,
};
#[cfg(not(swmr_loom))]
use swmr_barrier::{Accelerated, Backend, BarrierError, InitPolicy};

#[cfg(not(swmr_loom))]
fn main() -> Result<(), Box<dyn Error>> {
    let policy = if args().any(|arg| arg == "--allow-global") {
        InitPolicy::AllowGlobal
    } else {
        InitPolicy::ProcessOnly
    };

    let start = Instant::now();
    let backend = Accelerated::probe(policy).result?;
    let cold = start.elapsed();
    println!("{:?}: first init {cold:?}", backend.kind());

    let stop = AtomicBool::new(false);
    thread::scope(|scope| {
        let (signal, ready) = channel();
        let done = &stop;
        scope.spawn(move || {
            #[cfg(any(target_os = "linux", target_os = "windows"))]
            cpus::pin(1);
            signal.send(()).unwrap();
            while !done.load(Relaxed) {
                backend.light();
                spin_loop();
            }
        });
        struct StopPeer<'a>(&'a AtomicBool);
        impl Drop for StopPeer<'_> {
            fn drop(&mut self) {
                self.0.store(true, Relaxed);
            }
        }
        let _stop_peer = StopPeer(&stop);
        ready.recv().unwrap();
        #[cfg(any(target_os = "linux", target_os = "windows"))]
        cpus::pin(0);
        measure("repeat init", || {
            let candidate = Accelerated::try_init_with(policy)?;
            assert_eq!(candidate.kind(), backend.kind());
            Ok(())
        })?;
        measure("steady heavy", || backend.try_heavy())
    })?;
    Ok(())
}

#[cfg(not(swmr_loom))]
fn measure(
    label: &str,
    mut sample: impl FnMut() -> Result<(), BarrierError>,
) -> Result<(), BarrierError> {
    let mut timings = Vec::with_capacity(1001);
    for _ in 0..1001 {
        let start = Instant::now();
        sample()?;
        timings.push(start.elapsed());
    }
    timings.sort_unstable();
    println!(
        "{label}: n={} p50={:?} p99={:?}",
        timings.len(),
        timings[500],
        timings[990]
    );
    Ok(())
}

#[cfg(swmr_loom)]
fn main() {
    eprintln!("Use a native build to measure OS barriers");
}
