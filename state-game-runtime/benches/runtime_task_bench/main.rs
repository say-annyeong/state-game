mod characteristics;
mod helpers;
mod instructions;

use std::time::Duration;

use criterion::{Criterion, criterion_group, criterion_main};

criterion_group!(
    name = benches;
    config = Criterion::default()
        .warm_up_time(Duration::from_millis(300))
        .measurement_time(Duration::from_millis(800))
        .sample_size(50);
    targets =
        instructions::bench_all_instructions,
        characteristics::bench_all_characteristics
);

criterion_main!(benches);
