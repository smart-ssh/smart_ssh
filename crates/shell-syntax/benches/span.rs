use criterion::{criterion_group, criterion_main, Criterion};
use shell_syntax::Span;
use std::hint::black_box;

fn bench_slice(c: &mut Criterion) {
    let input = "echo hello world";
    c.bench_function("span_slice", |b| {
        b.iter(|| Span::new(5, 10).slice(black_box(input)))
    });
}

criterion_group!(benches, bench_slice);
criterion_main!(benches);
