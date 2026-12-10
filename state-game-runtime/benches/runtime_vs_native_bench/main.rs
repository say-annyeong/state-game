mod execution;
mod helpers;
mod instructions;
mod workloads;

use std::time::Duration;

use criterion::{Criterion, criterion_group, criterion_main};

criterion_group!(
    name = benches;
    config = Criterion::default()
        .warm_up_time(Duration::from_millis(300))
        .measurement_time(Duration::from_millis(800))
        .sample_size(50);
    targets =
        instructions::bench_instructions_vs_native,
        workloads::bench_workloads_vs_native,
        execution::bench_execution_overhead
);

criterion_main!(benches);
