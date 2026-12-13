//! Native smoke tests by default. SWMR_STRESS=1 also pins the store/load
//! workers to distinct allowed CPUs on Linux and Windows and runs more rounds.
#![cfg(not(swmr_loom))]

#[cfg(any(target_os = "linux", target_os = "windows"))]
#[path = "../support/cpus.rs"]
mod cpus;

use std::{
    env::var,
    hint::spin_loop,
    panic::{AssertUnwindSafe, catch_unwind, resume_unwind},
    sync::{
        Barrier,
        atomic::{
            AtomicBool, AtomicUsize,
            Ordering::{AcqRel, Acquire, Relaxed, Release},
        },
    },
    thread,
    time::{Duration, Instant},
};
#[cfg(any(target_os = "linux", target_os = "windows"))]
use swmr_barrier::InitPolicy;
use swmr_barrier::{Accelerated, Backend, BarrierError, Portable};

const DEADLINE: Duration = Duration::from_secs(120);

fn stress() -> bool {
    var("SWMR_STRESS").as_deref() == Ok("1")
}

// A one-way publication test, not a seqlock: the version isn't rechecked.
// Monotone generations replace per-round thread creation and shared resets.
fn publication(readers: usize, three_words: bool) {
    let (data, middle, version) = (
        AtomicUsize::new(0),
        AtomicUsize::new(0),
        AtomicUsize::new(0),
    );
    let start = Barrier::new(readers + 1);
    let rounds = if stress() { 100_000 } else { 2_000 };

    thread::scope(|scope| {
        for _ in 0..readers {
            scope.spawn(|| {
                start.wait();
                for _ in 0..rounds {
                    let published = version.load(Relaxed);
                    Portable.light();
                    let required = if three_words {
                        let value = middle.load(Relaxed);
                        Portable.light();
                        assert!(value >= published);
                        value
                    } else {
                        published
                    };
                    assert!(data.load(Relaxed) >= required);
                }
            });
        }
        start.wait();
        for generation in 1..=rounds {
            data.store(generation, Relaxed);
            Portable.try_heavy().unwrap();
            if three_words {
                middle.store(generation, Relaxed);
                Portable.try_heavy().unwrap();
            }
            version.store(generation, Relaxed);
        }
    });
}

#[test]
fn one_way_publication() {
    publication(1, false);
    publication(4, false);
}

#[test]
fn multi_variable_ordering() {
    publication(1, true);
}

#[derive(Debug, PartialEq, Eq)]
enum Failure {
    Heavy {
        worker: usize,
        round: usize,
        error: BarrierError,
    },
    Timeout {
        worker: usize,
        round: usize,
    },
    Cancelled,
}

struct Run {
    cancelled: AtomicBool,
    deadline: Instant,
}

impl Run {
    // Poll only outside the measured store/barrier/load interval.
    fn wait(&self, worker: usize, round: usize, ready: impl Fn() -> bool) -> Result<(), Failure> {
        loop {
            for _ in 0..64 {
                if ready() {
                    return Ok(());
                }
                spin_loop();
            }
            if self.cancelled.load(Relaxed) {
                return Err(Failure::Cancelled);
            }
            if Instant::now() >= self.deadline {
                return Err(Failure::Timeout { worker, round });
            }
            thread::yield_now(); // Make progress on a single-vCPU guest too.
        }
    }
}

// A failed or panicking worker must wake its peer. Join both before surfacing
// the original cause; cancellation must never mask it.
fn pair<T: Send>(
    timeout: Duration,
    work: impl Fn(usize, &Run) -> Result<T, Failure> + Sync,
) -> Result<[T; 2], Failure> {
    let run = Run {
        cancelled: AtomicBool::new(false),
        deadline: Instant::now() + timeout,
    };
    let worker = |side| {
        let result = catch_unwind(AssertUnwindSafe(|| work(side, &run)));
        if !matches!(result, Ok(Ok(_))) {
            run.cancelled.store(true, Relaxed);
        }
        result.unwrap_or_else(|payload| resume_unwind(payload))
    };
    let [a, b] = thread::scope(|scope| {
        let handles = [0, 1].map(|side| scope.spawn(move || worker(side)));
        handles.map(|handle| handle.join())
    });
    let [a, b] = [a, b].map(|result| result.unwrap_or_else(|payload| resume_unwind(payload)));
    match (a, b) {
        (Ok(left), Ok(right)) => Ok([left, right]),
        (Err(Failure::Cancelled), Err(cause))
        | (Err(Failure::Timeout { .. }), Err(cause @ Failure::Heavy { .. }))
        | (Err(cause), _)
        | (_, Err(cause)) => Err(cause),
    }
}

#[derive(Default)]
#[repr(align(64))]
struct Flag(AtomicUsize);

fn store_load<B: Backend>(backend: B) {
    let rounds = if stress() { 20_000 } else { 64 };
    // A fresh cache-line-separated pair per round. Only a start gate *before*
    // the two independent publications. No handshake until both loads finish.
    let flags = Vec::<[Flag; 2]>::from_iter((0..rounds).map(|_| Default::default()));
    let ready = AtomicUsize::new(0);
    let [reader, writer] = pair(DEADLINE, |side, run| {
        #[cfg(any(target_os = "linux", target_os = "windows"))]
        let cpu = stress().then(|| cpus::pin(side));
        #[cfg(not(any(target_os = "linux", target_os = "windows")))]
        let cpu = None::<usize>;
        let mut observations = Vec::with_capacity(rounds);
        for (round, words) in flags.iter().enumerate() {
            ready.fetch_add(1, AcqRel);
            run.wait(side, round, || ready.load(Acquire) >= 2 * (round + 1))?;

            words[side].0.store(1, Release);
            if side == 0 {
                backend.light();
            } else {
                backend.try_heavy().map_err(|error| Failure::Heavy {
                    worker: side,
                    round,
                    error,
                })?;
            }
            observations.push(words[1 - side].0.load(Acquire));
        }
        Ok((cpu, observations))
    })
    .unwrap();
    if reader.0.is_some() {
        assert_ne!(reader.0, writer.0);
    }
    for (round, seen) in reader.1.into_iter().zip(writer.1).enumerate() {
        assert_ne!(seen, (0, 0), "both missed the peer in round {round}");
    }
    println!(
        "Store/load: {rounds} successful pairs, CPUs {:?}/{:?}",
        reader.0, writer.0
    );
}

#[test]
fn portable_store_load() {
    store_load(Portable);
}

fn ping_pong(
    backend: &impl Backend,
    rounds: usize,
    timeout: Duration,
    heavy: impl Fn(usize, usize) -> Result<(), BarrierError> + Sync,
) -> Result<(), Failure> {
    let (flag, data) = (AtomicUsize::new(0), AtomicUsize::new(0));
    pair(timeout, |worker, run| {
        for round in 0..rounds {
            let turn = round * 2 + worker;
            run.wait(worker, round, || flag.load(Relaxed) == turn)?;
            backend.light();
            assert_eq!(data.load(Relaxed), turn, "worker {worker}, round {round}");
            data.store(turn + 1, Relaxed);
            heavy(worker, round).map_err(|error| Failure::Heavy {
                worker,
                round,
                error,
            })?;
            flag.store(turn + 1, Relaxed);
        }
        Ok(())
    })?;
    Ok(())
}

#[test]
fn portable_ping_pong() {
    ping_pong(&Portable, 1000, DEADLINE, |_, _| Portable.try_heavy()).unwrap();
}

#[test]
fn ping_pong_keeps_first_error_on_either_side() {
    for side in [0, 1] {
        let deadline = Duration::from_secs(5);
        let start = Instant::now();
        let error = BarrierError::HeavyBarrierFailed(12);
        let result = ping_pong(&Portable, 32, deadline, |worker, round| {
            if (worker, round) == (side, 3) {
                Err(error)
            } else {
                Portable.try_heavy()
            }
        });
        assert_eq!(
            result,
            Err(Failure::Heavy {
                worker: side,
                round: 3,
                error
            })
        );
        assert!(start.elapsed() < deadline);
    }
}

#[test]
fn ping_pong_keeps_panic_and_bounds_stalled_poll() {
    let result = catch_unwind(|| {
        let _ = ping_pong(&Portable, 32, Duration::from_secs(5), |side, round| {
            if (side, round) == (1, 3) {
                panic!("worker 1, round 3");
            }
            Portable.try_heavy()
        });
    });
    assert_eq!(
        result.unwrap_err().downcast_ref::<&str>(),
        Some(&"worker 1, round 3")
    );
    let run = Run {
        cancelled: AtomicBool::new(false),
        deadline: Instant::now(),
    };
    assert_eq!(
        run.wait(1, 2, || false),
        Err(Failure::Timeout {
            worker: 1,
            round: 2
        })
    );
}

#[test]
#[cfg(any(target_os = "linux", target_os = "windows"))]
fn native_accelerated_store_load_and_ping_pong() {
    let probe = Accelerated::probe(InitPolicy::AllowGlobal);
    let backend = match probe.result {
        Ok(backend) => backend,
        Err(error) if var("SWMR_REQUIRE_ACCELERATED").as_deref() != Ok("1") && !stress() => {
            eprintln!("Skipping OS acceleration: {error}");
            return;
        }
        Err(_) => panic!("OS acceleration required: {probe:?}"),
    };
    println!(
        "Accelerated {:?}; prior failure: {:?}",
        backend.kind(),
        probe.private_failure
    );
    store_load(backend);
    ping_pong(
        &backend,
        if stress() { 10_000 } else { 32 },
        DEADLINE,
        |_, _| backend.try_heavy(),
    )
    .unwrap();
}

#[test]
#[cfg(not(any(target_os = "linux", target_os = "windows")))]
fn unsupported_platform() {
    assert!(matches!(
        Accelerated::try_init(),
        Err(BarrierError::Unsupported)
    ));
}
