//! `benchmark-builder`

use crate::*;
use crate::{Args, Category, Field, Kind, Tool};

pub(crate) fn parse_series(line: &str) -> (String, Vec<f64>) {
    let (label, rest) = match line.split_once(':') {
        Some((l, r)) if !l.trim().is_empty() && l.parse::<f64>().is_err() => (l.trim(), r),
        _ => ("", line),
    };
    let data: Vec<f64> = rest
        .split([',', ';', ' ', '\t'])
        .filter_map(|t| t.trim().parse::<f64>().ok())
        .collect();
    (label.to_string(), data)
}

pub(crate) fn mean(data: &[f64]) -> f64 {
    if data.is_empty() {
        0.0
    } else {
        data.iter().sum::<f64>() / data.len() as f64
    }
}

pub(crate) fn variance(data: &[f64]) -> f64 {
    let m = mean(data);
    let squared: Vec<f64> = data.iter().map(|v| (v - m).powi(2)).collect();
    mean(&squared)
}

/// it-tools rounds every displayed statistic to three decimals.
pub(crate) fn round3(v: f64) -> String {
    fmt_f((v * 1000.0).round() / 1000.0)
}

pub(crate) fn median(data: &[f64]) -> f64 {
    let mut sorted = data.to_vec();
    sorted.sort_by(f64::total_cmp);
    match sorted.len() {
        0 => 0.0,
        n if n % 2 == 1 => sorted[n / 2],
        n => (sorted[n / 2 - 1] + sorted[n / 2]) / 2.0,
    }
}

/// A suite with no parseable values stands at the end with 0 samples and no
/// numbers, rather than taking the whole table down: one mistyped line must not
/// blank the other suites. It used to come first, with a mean of 0 that made
/// every real suite infinitely slower.
pub(crate) fn benchmark_builder(args: &Args) -> anyhow::Result<String> {
    let id = "benchmark-builder";
    let text = nonempty("suites", a(args, id, "suites"))?;
    let unit = a(args, id, "unit").trim().to_string();

    let mut suites: Vec<(String, Vec<f64>)> = Vec::new();
    for (i, line) in text.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let (mut label, data) = parse_series(line);
        if label.is_empty() {
            label = format!("Suite {}", i + 1);
        }
        suites.push((label, data));
    }
    if suites.is_empty() {
        anyhow::bail!("no suites: put one per line, e.g. `Suite 1: 5, 10`");
    }
    suites.sort_by(|x, y| {
        (x.1.is_empty().cmp(&y.1.is_empty())).then(mean(&x.1).total_cmp(&mean(&y.1)))
    });
    let best = mean(&suites[0].1);

    let mut out = String::from(
        "| Position | Suite | Samples | Mean | Median | Min | Max | Variance |\n\
         | --- | --- | --- | --- | --- | --- | --- | --- |\n",
    );
    for (i, (label, data)) in suites.iter().enumerate() {
        if data.is_empty() {
            out.push_str(&format!(
                "| {} | {label} | 0 | — | — | — | — | — |\n",
                i + 1
            ));
            continue;
        }
        let m = mean(data);
        let cmp = if i != 0 && best != m {
            let ratio = if best == 0.0 {
                "∞".to_string()
            } else {
                round3(m / best)
            };
            format!(" (+{}{unit} ; x{ratio})", round3(m - best))
        } else {
            String::new()
        };
        out.push_str(&format!(
            "| {} | {} | {} | {}{unit}{} | {}{unit} | {}{unit} | {}{unit} | {}{unit}{} |\n",
            i + 1,
            label,
            data.len(),
            round3(m),
            cmp,
            round3(median(data)),
            round3(data.iter().copied().fold(f64::INFINITY, f64::min)),
            round3(data.iter().copied().fold(f64::NEG_INFINITY, f64::max)),
            round3(variance(data)),
            if unit.is_empty() { "" } else { "²" },
        ));
    }
    Ok(out)
}

pub static TOOL: Tool = Tool {
    id: "benchmark-builder",
    name: "Benchmark builder",
    description: "Compare execution times of tasks: mean, median, min, max and variance.",
    category: Category::Math,
    keywords: &[
        "benchmark",
        "builder",
        "mean",
        "median",
        "variance",
        "compare",
        "statistics",
    ],
    fields: &[
        Field::area("suites", "One suite per line: `Suite name: 5, 10, 12`"),
        Field::text("unit", "Unit (e.g. ms)"),
    ],
    kind: Kind::Pure,
    run: benchmark_builder,
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::*;

    #[test]
    fn benchmark_statistics() {
        assert_eq!(mean(&[]), 0.0);
        assert_eq!(mean(&[5.0, 10.0]), 7.5);
        assert_eq!(variance(&[5.0, 10.0]), 6.25);
        assert_eq!(variance(&[]), 0.0);
        let (label, data) = parse_series("Suite 1: 5, 10");
        assert_eq!(label, "Suite 1");
        assert_eq!(data, vec![5.0, 10.0]);
        let (label, data) = parse_series("1 2 3");
        assert_eq!(label, "");
        assert_eq!(data, vec![1.0, 2.0, 3.0]);

        let out = run(
            "benchmark-builder",
            &[("suites", "Suite 1: 5, 10\nSuite 2: 8, 12"), ("unit", "ms")],
        )
        .unwrap();
        assert!(
            out.starts_with(
                "| Position | Suite | Samples | Mean | Median | Min | Max | Variance |\n"
            ),
            "{out}"
        );
        assert!(
            out.contains("| 1 | Suite 1 | 2 | 7.5ms | 7.5ms | 5ms | 10ms | 6.25ms² |"),
            "{out}"
        );
        assert!(out.contains("Suite 2"));
        assert!(out.contains("x1.333"), "{out}");

        assert!(run("benchmark-builder", &[]).is_err());
        // Interface change: a line with no numbers is a 0-sample suite, as
        // `data.filter(_.isNumber)` makes it upstream, not a hard error.
        assert!(
            run(
                "benchmark-builder",
                &[("suites", "nothing numeric\nSuite 2: 4")]
            )
            .unwrap()
            .contains("| 1 | Suite 2 | 1 | 4 | 4 | 4 | 4 | 0 |\n| 2 | Suite 1 | 0 | — |")
        );
    }
}
