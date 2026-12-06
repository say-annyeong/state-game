use criterion::{Criterion, criterion_group, criterion_main};

use std::{hint::black_box, sync::Arc};

use state_game_runtime::virtual_machine::types::persistent_vector::PersistentVector;

fn bench_push(criterion: &mut Criterion) {
    let mut group = criterion.benchmark_group("push");

    group.bench_function("vector_push", |benchmark| {
        benchmark.iter(|| {
            let mut vector = Vec::new();

            for index in 0..10000 {
                vector.push(black_box(index));
            }

            black_box(vector);
        });
    });

    group.bench_function("persistent_vector_push", |benchmark| {
        benchmark.iter(|| {
            let mut vector = PersistentVector::new();

            for index in 0..10000 {
                vector = vector.push(Arc::new(black_box(index)));
            }

            black_box(vector);
        });
    });

    group.finish();
}

fn bench_get(criterion: &mut Criterion) {
    let mut persistent_vector = PersistentVector::new();

    for index in 0..100000 {
        persistent_vector = persistent_vector.push(Arc::new(index));
    }

    let mut vector = Vec::new();

    for index in 0..100000 {
        vector.push(index);
    }

    let mut group = criterion.benchmark_group("get");

    group.bench_function("vector_get", |benchmark| {
        benchmark.iter(|| {
            let mut sum = 0_u64;

            for index in 0..100000 {
                sum += vector[black_box(index)] as u64;
            }

            black_box(sum);
        });
    });

    group.bench_function("persistent_vector_get", |benchmark| {
        benchmark.iter(|| {
            let mut sum = 0_u64;

            for index in 0..100000 {
                sum += *persistent_vector.get(black_box(index)).unwrap() as u64;
            }

            black_box(sum);
        });
    });

    group.finish();
}

fn benchmark_iteration(criterion: &mut Criterion) {
    let mut persistent_vector = PersistentVector::new();

    for index in 0..100000 {
        persistent_vector = persistent_vector.push(Arc::new(index));
    }

    criterion.bench_function("persistent_vector_iter", |benchmark| {
        benchmark.iter(|| {
            let mut sum = 0_u64;

            for value in persistent_vector.iter() {
                sum += *value as u64;
            }

            black_box(sum);
        });
    });
}

fn bench_clone(criterion: &mut Criterion) {
    let mut persistent_vector = PersistentVector::new();

    for index in 0..100000 {
        persistent_vector = persistent_vector.push(Arc::new(index));
    }

    criterion.bench_function("persistent_vector_clone", |benchmark| {
        benchmark.iter(|| {
            let cloned = persistent_vector.clone();

            black_box(cloned);
        });
    });
}

fn bench_set(criterion: &mut Criterion) {
    let mut persistent_vector = PersistentVector::new();

    for index in 0..100000 {
        persistent_vector = persistent_vector.push(Arc::new(index));
    }

    criterion.bench_function("persistent_vector_set", |benchmark| {
        benchmark.iter(|| {
            let result = persistent_vector
                .set(black_box(50000), black_box(999))
                .unwrap();

            black_box(result);
        });
    });
}

criterion_group!(
    benches,
    bench_push,
    bench_get,
    benchmark_iteration,
    bench_clone,
    bench_set
);

criterion_main!(benches);
