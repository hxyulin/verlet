//! Without the `trace` feature `#[verlet::task]` is `#[embassy_executor::task]`
//! and no profiler is needed to link.
//!
//! The executor of the test build has its `trace` feature on for the other
//! test binaries, so this one defines hooks that count and do nothing else.

#![cfg(not(feature = "trace"))]

use std::sync::atomic::{AtomicU32, Ordering};

use embassy_executor::SpawnError;
use embassy_executor::raw::Executor;
use embassy_futures::yield_now;
use verlet_embassy as verlet;

static SPAWNS: AtomicU32 = AtomicU32::new(0);
static ENDS: AtomicU32 = AtomicU32::new(0);
static SUM: AtomicU32 = AtomicU32::new(0);

macro_rules! hooks {
    ($($name:ident($($arg:ident),*) $body:block)*) => {$(
        // SAFETY: `embassy-executor` declares the symbol with this signature.
        #[unsafe(no_mangle)]
        fn $name($($arg: u32),*) $body
    )*};
}

hooks! {
    _embassy_trace_poll_start(_executor) {}
    _embassy_trace_executor_idle(_executor) {}
    _embassy_trace_task_new(_executor, _task) { SPAWNS.fetch_add(1, Ordering::Relaxed); }
    _embassy_trace_task_ready_begin(_executor, _task) {}
    _embassy_trace_task_exec_begin(_executor, _task) {}
    _embassy_trace_task_exec_end(_executor, _task) {}
    _embassy_trace_task_end(_executor, _task) { ENDS.fetch_add(1, Ordering::Relaxed); }
}

// SAFETY: `embassy-executor` declares `__pender` with this signature.
#[unsafe(export_name = "__pender")]
fn pender(_context: *mut ()) {}

const PERIOD_US: u32 = 1_000;

/// Adds its argument after one yield.
#[verlet::task(name = "adder", period_us = PERIOD_US, deadline_us = 2 * PERIOD_US, pool_size = 2)]
async fn add(mut amount: u32) {
    yield_now().await;
    amount += 1;
    SUM.fetch_add(amount, Ordering::Relaxed);
}

#[verlet::task]
async fn once() {
    SUM.fetch_add(100, Ordering::Relaxed);
}

#[test]
fn the_attribute_declares_an_ordinary_task_with_its_pool() {
    let executor: &'static Executor = Box::leak(Box::new(Executor::new(std::ptr::null_mut())));
    let spawner = executor.spawner();

    let (first, second) = (add(1).unwrap(), add(10).unwrap());
    assert_ne!(first.id(), second.id());
    assert!(matches!(add(0), Err(SpawnError::Busy)));
    spawner.spawn(first);
    spawner.spawn(second);
    spawner.spawn(once().unwrap());
    assert!(matches!(once(), Err(SpawnError::Busy)));

    for _ in 0..3 {
        // SAFETY: only this thread polls the executor, and never from inside a poll.
        unsafe { executor.poll() };
    }
    assert_eq!(SUM.load(Ordering::Relaxed), 2 + 11 + 100);
    assert_eq!(
        (SPAWNS.load(Ordering::Relaxed), ENDS.load(Ordering::Relaxed)),
        (3, 3)
    );
    // The storage is free again.
    spawner.spawn(once().unwrap());
    assert_eq!(SPAWNS.load(Ordering::Relaxed), 4);
}
