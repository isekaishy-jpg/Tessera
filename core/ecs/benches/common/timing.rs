//! Shared reporting for release workloads.
use std::time::Instant;

/// Median and range printed beside the unmodified acceptance cap.
pub(crate) fn report(name: &str, mut samples: Vec<f64>, limit: f64, units: &str) -> bool {
    if std::env::args().any(|arg| arg == "--samples") {
        println!("{name} samples ({units}) {samples:.4?}");
    }
    samples.sort_by(f64::total_cmp);
    let median = samples[samples.len() / 2];
    println!(
        "{name} median={median:.3} {units} max_allowed={limit:.3} n={} range={:.3}..{:.3} {}",
        samples.len(),
        samples[0],
        samples[samples.len() - 1],
        if median <= limit { "PASS" } else { "MISS" }
    );
    median <= limit
}

/// Milliseconds elapsed since the given instant.
pub(crate) fn ms(start: Instant) -> f64 {
    start.elapsed().as_secs_f64() * 1000.0
}
