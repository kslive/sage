//! Shared report format of Sage's perf benches (`scripts/bench.sh` collects them).
//!
//! Every bench prints one TSV line per metric — `metric<TAB>value<TAB>unit<TAB>budget<TAB>status`
//! (`budget` `-` when there is none, `status` `ok`/`OVER`/`info`) — after a `# <bench>` header, and
//! exits 1 when any metric is over its budget. Reports carry names and numbers only, never note
//! text (lessons: no note contents in reports).

use std::time::Instant;

/// Match AppKit's main thread when running the UI without a foreground
/// window. Keep the same timing and frame budgets as the visible app.
pub fn use_interactive_qos() {
    unsafe extern "C" {
        fn pthread_set_qos_class_self_np(qos_class: u32, relative_priority: i32) -> i32;
    }
    // SAFETY: <pthread/qos.h>, current thread, QOS_CLASS_USER_INTERACTIVE.
    let status = unsafe { pthread_set_qos_class_self_np(0x21, 0) };
    assert_eq!(status, 0, "could not set UI test thread QoS");
}

pub struct Report {
    name: &'static str,
    over: usize,
}

impl Report {
    pub fn new(name: &'static str) -> Report {
        println!("# {name}\nmetric\tvalue\tunit\tbudget\tstatus");
        Report { name, over: 0 }
    }

    /// One metric; `budget` is an upper bound (`value > budget` = over).
    pub fn metric(&mut self, metric: &str, value: f64, unit: &str, budget: Option<f64>) {
        let status = match budget {
            Some(b) if value > b => {
                self.over += 1;
                "OVER"
            }
            Some(_) => "ok",
            None => "info",
        };
        let b = budget.map_or_else(|| "-".to_string(), |b| format!("{b}"));
        println!("{metric}\t{value:.2}\t{unit}\t{b}\t{status}");
    }

    /// Prints the verdict and exits (1 when a budget was exceeded).
    pub fn finish(self) -> ! {
        if self.over == 0 {
            println!("# {}: every budget met", self.name);
            std::process::exit(0)
        }
        println!("# {}: {} metric(s) over budget", self.name, self.over);
        std::process::exit(1)
    }
}

/// Milliseconds spent in `f` (and its result).
pub fn time_ms<T>(f: impl FnOnce() -> T) -> (T, f64) {
    let t = Instant::now();
    let r = f();
    (r, t.elapsed().as_secs_f64() * 1000.0)
}

/// Nearest-rank percentile (`p` in 0..=100) of unsorted samples; 0 for none.
pub fn percentile(samples: &[f64], p: f64) -> f64 {
    if samples.is_empty() {
        return 0.0;
    }
    let mut v = samples.to_vec();
    v.sort_by(f64::total_cmp);
    let rank = ((p / 100.0) * v.len() as f64).ceil().max(1.0) as usize;
    v[rank.min(v.len()) - 1]
}

/// Deterministic xorshift for synthetic data (benches must be reproducible).
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Rng {
        Rng(seed.max(1))
    }
    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    pub fn below(&mut self, n: usize) -> usize {
        (self.next_u64() % n as u64) as usize
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percentiles() {
        let v = [5.0, 1.0, 3.0, 2.0, 4.0];
        assert_eq!(percentile(&v, 50.0), 3.0);
        assert_eq!(percentile(&v, 95.0), 5.0);
        assert_eq!(percentile(&v, 0.0), 1.0);
        assert_eq!(percentile(&[], 50.0), 0.0);
    }

    #[test]
    fn rng_is_deterministic() {
        let (mut a, mut b) = (Rng::new(7), Rng::new(7));
        assert!((0..100).all(|_| a.next_u64() == b.next_u64()));
    }
}
