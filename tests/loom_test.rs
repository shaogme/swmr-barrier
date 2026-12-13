#![cfg(swmr_loom)]

use loom::{
    model,
    sync::{
        Arc,
        atomic::{
            AtomicUsize,
            Ordering::{Acquire, Relaxed, Release},
        },
    },
    thread,
};
use std::sync::{Arc as CounterRef, atomic::AtomicUsize as Counter};
use swmr_barrier::{Accelerated, Backend, BarrierError, Portable};

#[test]
fn message_passing() {
    model(|| {
        let pair = Arc::new((AtomicUsize::new(0), AtomicUsize::new(0)));
        let sender = pair.clone();
        let writer = thread::spawn(move || {
            sender.0.store(1, Relaxed);
            Portable.try_heavy().unwrap();
            sender.1.store(1, Relaxed);
        });

        let published = pair.1.load(Relaxed);
        Portable.light();
        let data = pair.0.load(Relaxed);
        assert!(published == 0 || data == 1);
        writer.join().unwrap();
    });
}

#[test]
fn store_load_cannot_both_miss() {
    // Count completed executions only, never feed the counter into the model.
    let executions = CounterRef::new(Counter::new(0));
    let completed = executions.clone();
    model(move || {
        let pair = Arc::new((AtomicUsize::new(0), AtomicUsize::new(0)));
        let writer_pair = pair.clone();
        let writer = thread::spawn(move || {
            writer_pair.0.store(1, Release);
            Portable.try_heavy().unwrap();
            writer_pair.1.load(Acquire)
        });

        pair.1.store(1, Release);
        Portable.light();
        let saw_writer = pair.0.load(Acquire);
        let saw_reader = writer.join().unwrap();
        assert_ne!((saw_reader, saw_writer), (0, 0));
        completed.fetch_add(1, Relaxed);
    });
    let runs = executions.load(Relaxed);
    assert!(runs > 1, "Loom explored only {runs} execution(s)");
    println!("Portable store/load: {runs} completed model executions");
}

#[test]
fn acceleration_is_unavailable_with_loom() {
    assert!(matches!(
        Accelerated::try_init(),
        Err(BarrierError::Unsupported)
    ));
}
