//! Release benchmark reporting: a human line and a `qualify|` record per measurement.

use std::time::Instant;

/// Print the median and range beside the unmodified acceptance cap, then the gate's record.
/// Returns whether the median is within the limit.
pub fn report(name: &str, mut samples: Vec<f64>, limit: f64, units: &str) -> bool {
    print_samples(name, &samples, units);
    let line = record(name, units, Some(limit), &samples);
    samples.sort_by(f64::total_cmp);
    let median = samples[samples.len() / 2];
    println!(
        "{name} median={median:.3} {units} max_allowed={limit:.3} n={} range={:.3}..{:.3} {}",
        samples.len(),
        samples[0],
        samples[samples.len() - 1],
        if median <= limit { "PASS" } else { "MISS" }
    );
    println!("{line}");
    median <= limit
}

/// Print the median and range of an ungated measurement, then its record without a limit.
pub fn observe(name: &str, mut samples: Vec<f64>, units: &str) {
    print_samples(name, &samples, units);
    let line = record(name, units, None, &samples);
    samples.sort_by(f64::total_cmp);
    println!(
        "{name} median={:.3} {units} n={} range={:.3}..{:.3}",
        samples[samples.len() / 2],
        samples.len(),
        samples[0],
        samples[samples.len() - 1],
    );
    println!("{line}");
}

/// Milliseconds elapsed since the given instant.
pub fn ms(start: Instant) -> f64 {
    start.elapsed().as_secs_f64() * 1000.0
}

/// Raw samples in measurement order, printed only with `--samples`.
fn print_samples(name: &str, samples: &[f64], units: &str) {
    if std::env::args().any(|arg| arg == "--samples") {
        println!("{name} samples ({units}) {samples:.4?}");
    }
}

/// The line `qualify|name|units|limit|s1,s2,...` that `tools/qualify` reads: samples in
/// measurement order and shortest round-trip form, limit `-` for an ungated measurement.
fn record(name: &str, units: &str, limit: Option<f64>, samples: &[f64]) -> String {
    let limit = limit.map_or_else(|| "-".to_string(), |l| l.to_string());
    let samples: Vec<String> = samples.iter().map(f64::to_string).collect();
    format!("qualify|{name}|{units}|{limit}|{}", samples.join(","))
}
