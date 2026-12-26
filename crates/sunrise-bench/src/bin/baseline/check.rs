//! `--check`'s verdict: a run against the hard limits in `bench/baseline.json`,
//! printed beside each metric's move from the value recorded there.

use std::path::Path;
use std::process::ExitCode;

use serde_json::Value;

/// Hold `metrics` to `platform`'s `limits` in the file at `baseline_path`,
/// printing one line per metric.
///
/// Every metric is a cost, a latency or a resident size, so *higher is worse*:
/// one above its limit fails, and one at its limit does not. A metric with no
/// limit on this platform fails too, or a bench added without one would pass at
/// any value.
///
/// The move from `platform`'s recorded value is printed and never judged. One
/// commit's runs on the shared runners differ by more than most regressions.
pub(super) fn check_against(
    baseline_path: &Path,
    platform: &str,
    metrics: &[(String, f64)],
) -> ExitCode {
    let Ok(text) = std::fs::read_to_string(baseline_path) else {
        println!("::error::baseline: cannot read {}", baseline_path.display());
        return ExitCode::FAILURE;
    };
    let Ok(doc) = serde_json::from_str::<Value>(&text) else {
        println!(
            "::error::baseline: {} is not valid JSON",
            baseline_path.display()
        );
        return ExitCode::FAILURE;
    };
    let number = |object: Option<&Value>, key: &str| object?.get(key)?.as_f64();
    let of_platform = |table: &str| doc.get(table).and_then(|t| t.get(platform));
    let limits = of_platform("limits");
    let recorded = of_platform("platforms");

    let mut failures = Vec::new();
    for (key, current) in metrics {
        let moved = match number(recorded, key) {
            Some(was) if was > 0.0 => {
                let pct = (current - was) / was * 100.0;
                format!("recorded {was:.2}, {pct:+.1}%")
            }
            _ => format!("nothing recorded for {platform}"),
        };
        let Some(limit) = number(limits, key) else {
            println!("  {key}: {current:.2}, no limit ({moved})");
            failures.push(format!("{key} has no limit on {platform}"));
            continue;
        };
        let over = *current > limit;
        println!(
            "  {key}: {current:.2} of {limit:.2} ({moved}){}",
            if over { " OVER THE LIMIT" } else { "" }
        );
        if over {
            failures.push(format!("{key} is {current:.2}, over its limit {limit:.2}"));
        }
    }
    if failures.is_empty() {
        println!("baseline: {} metric(s) within their limits.", metrics.len());
        return ExitCode::SUCCESS;
    }
    for failure in &failures {
        println!("::error::{failure}");
    }
    ExitCode::FAILURE
}
