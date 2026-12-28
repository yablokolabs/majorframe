//! What the agent says of itself, once a second, and how `majorframe top` shows it.

use std::{fmt::Write as _, fs, path::Path};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

use crate::policy::{BUCKETS, Part};

pub const PATH: &str = "/run/majorframe/status.json";

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Status {
    /// When this was written, in seconds since 1970.
    pub at: u64,
    pub processors: usize,
    /// What is wrong with asking virtax whose machine is whose, if anything.
    pub trouble: Option<String>,
    pub partitions: Vec<Partition>,
    /// Machines whose guarantee is not kept, and why.
    pub refused: Vec<Refused>,
    /// How long new machines ran before the scheduler knew whose they were.
    pub arrivals: Arrivals,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Partition {
    pub number: u32,
    pub name: String,
    pub weight: u64,
    pub guarantee: Option<String>,
    pub machines: Vec<String>,
    /// Processors it had over the last second.
    pub processors: f64,
    /// 99 of 100 waits for a processor in the last second were under this, in microseconds; none if it never waited.
    pub wait_p99_us: Option<u64>,
    /// Everything since the partition began.
    pub ran_ns: u64,
    pub waited_ns: u64,
    pub turns: u64,
    pub cut_short: u64,
    pub frames: u64,
    pub frames_short: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Refused {
    pub machine: String,
    pub why: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Arrivals {
    pub machines: u64,
    pub last_ms: f64,
    pub longest_ms: f64,
}

/// 99 of 100 waits were under this many microseconds, by the kernel's buckets: bucket n is all under 2^n.
pub fn p99_us(now: &Part, before: &Part) -> Option<u64> {
    let waits: [u64; BUCKETS] = std::array::from_fn(|i| now.wait_us_log2[i].saturating_sub(before.wait_us_log2[i]));
    let all: u64 = waits.iter().sum();
    let mut under = 0;
    waits.iter().enumerate().find_map(|(n, count)| {
        under += count;
        (all > 0 && under * 100 >= all * 99).then_some(1 << n)
    })
}

pub fn write(status: &Status, path: &Path) -> Result<()> {
    let folder = path.parent().context("the status file is in no folder")?;
    fs::create_dir_all(folder)?;
    let new = path.with_extension("new");
    fs::write(&new, serde_json::to_vec_pretty(status)?)?;
    Ok(fs::rename(new, path)?) // so that a reader never sees half of it
}

pub fn read(path: &Path) -> Result<Status> {
    let bytes = fs::read(path).with_context(|| format!("reading {}: is majorframe running?", path.display()))?;
    Ok(serde_json::from_slice(&bytes)?)
}

fn span(us: u64) -> String {
    match us {
        0..1000 => format!("<{us} us"),
        1000..1_000_000 => format!("<{:.0} ms", us as f64 / 1000.0),
        _ => format!("<{:.0} s", us as f64 / 1e6),
    }
}

/// The status as `majorframe top` draws it.
pub fn draw(status: &Status) -> String {
    let mut out = String::new();
    let had: f64 = status.partitions.iter().map(|p| p.processors).sum();
    _ = writeln!(out, "Major Frame   {had:.2} of {} processors run machines", status.processors);
    if let Some(trouble) = &status.trouble {
        _ = writeln!(out, "virtax: {trouble}");
    }
    _ = writeln!(
        out,
        "\n{:<22} {:>4} {:>7} {:>6}  {:<24} {:>6}  {:>9}  FRAMES KEPT",
        "PARTITION", "VMS", "WEIGHT", "CPUS", "", "SHARE", "WAIT P99"
    );
    for p in &status.partitions {
        let share = if had > 0.0 { p.processors / had } else { 0.0 };
        let bar = "█".repeat((share * 24.0).round() as usize);
        let wait = p.wait_p99_us.map_or("-".into(), span);
        let kept = match &p.guarantee {
            Some(g) => format!("{}/{} at {g}", p.frames - p.frames_short, p.frames),
            None => String::new(),
        };
        let name: String = p.name.chars().take(22).collect();
        _ = writeln!(
            out,
            "{name:<22} {:>4} {:>7} {:>6.2}  {bar:<24} {:>5.1}%  {wait:>9}  {kept}",
            p.machines.len(),
            p.weight,
            p.processors,
            share * 100.0
        );
    }
    for r in &status.refused {
        _ = writeln!(out, "\n{} is not guaranteed what it asks for: {}", r.machine, r.why);
    }
    if status.arrivals.machines > 0 {
        let a = &status.arrivals;
        _ = writeln!(out, "\n{} machines arrived; the last was in its partition after {:.1} ms", a.machines, a.last_ms);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_99th_wait_of_a_hundred_is_told_by_its_bucket() {
        let (before, mut now) = (Part::default(), Part::default());
        assert_eq!(p99_us(&now, &before), None);
        now.wait_us_log2[3] = 98;
        now.wait_us_log2[10] = 1;
        now.wait_us_log2[12] = 1;
        assert_eq!(p99_us(&now, &before), Some(1024));
    }

    #[test]
    fn a_status_is_drawn_with_every_partition_and_refusal() {
        let partition = Partition { name: "acme".into(), processors: 1.0, weight: 100, ..Default::default() };
        let refused = vec![Refused { machine: "db".into(), why: "too much".into() }];
        let drawn = draw(&Status { processors: 2, partitions: vec![partition], refused, ..Default::default() });
        assert!(drawn.contains("acme") && drawn.contains("100.0%") && drawn.contains("db is not guaranteed"));
    }
}
