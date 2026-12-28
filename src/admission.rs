//! Which guarantees can all be kept at once.
//!
//! The scheduler gives guarantees by earliest deadline first across all processors. Goossens, Funk and Baruah (2003)
//! proved that this keeps every one of them on m processors when their shares add up to no more than
//! m - (m - 1) * the largest of them. One that does not fit is refused by name, never given and then broken.

use std::{fmt, str::FromStr, time::Duration};

/// So much processor time in every period.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Guarantee {
    pub budget: Duration,
    pub period: Duration,
}

/// The kernel looks at a running thread once a tick, and a tick is 1 ms: a guarantee can be no finer.
const FINEST: Duration = Duration::from_millis(1);
const LONGEST: Duration = Duration::from_secs(1);

impl Guarantee {
    pub fn share(&self) -> f64 {
        self.budget.as_secs_f64() / self.period.as_secs_f64()
    }
}

impl FromStr for Guarantee {
    type Err = String;

    /// `5ms/20ms`: 5 ms of processor time in every 20.
    fn from_str(text: &str) -> Result<Self, String> {
        let wrong = || format!("{text:?} is no guarantee: write it like 5ms/20ms");
        let (budget, period) = text.split_once('/').ok_or_else(wrong)?;
        let ms = |part: &str| {
            let ms: u64 = part.trim().strip_suffix("ms")?.trim().parse().ok()?;
            Some(Duration::from_millis(ms))
        };
        let (budget, period) = (ms(budget).ok_or_else(wrong)?, ms(period).ok_or_else(wrong)?);
        if budget < FINEST || period > LONGEST {
            return Err(format!("{text:?} is outside what can be kept: at least 1ms, in at most 1000ms"));
        }
        if budget > period {
            return Err(format!("{text:?} is more than one processor, and one machine can be guaranteed no more"));
        }
        Ok(Self { budget, period })
    }
}

impl fmt::Display for Guarantee {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}ms/{}ms", self.budget.as_millis(), self.period.as_millis())
    }
}

/// Whether `new` can be kept beside `kept` on `cpus` processors, of whose time `spare` (0 to 1) is held back for the host.
pub fn admit(cpus: usize, spare: f64, kept: &[Guarantee], new: Guarantee) -> Result<(), String> {
    let shares = || kept.iter().chain([&new]).map(Guarantee::share);
    let (sum, largest) = (shares().sum::<f64>(), shares().fold(0.0, f64::max));
    let m = cpus as f64;
    let bound = (m - (m - 1.0) * largest) * (1.0 - spare);
    if sum <= bound + 1e-9 {
        return Ok(());
    }
    Err(format!("the guarantees would come to {sum:.2} processors, and no more than {bound:.2} can be kept here"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn g(text: &str) -> Guarantee {
        text.parse().unwrap()
    }

    #[test]
    fn guarantees_are_read_as_written_and_nonsense_is_refused() {
        assert_eq!(g("5ms/20ms").to_string(), "5ms/20ms");
        assert_eq!(g(" 5ms / 20ms ").share(), 0.25);
        for bad in ["", "5", "5ms", "5/20", "0ms/20ms", "30ms/20ms", "5ms/2000ms", "-1ms/20ms", "5ms/0ms", "5ms/20ms/1"]
        {
            assert!(bad.parse::<Guarantee>().is_err(), "{bad}");
        }
    }

    #[test]
    fn one_processor_can_be_promised_whole_and_no_more() {
        assert!(admit(1, 0.0, &[g("10ms/20ms")], g("10ms/20ms")).is_ok());
        assert!(admit(1, 0.0, &[g("10ms/20ms")], g("11ms/20ms")).is_err());
        assert!(admit(1, 0.1, &[g("10ms/20ms")], g("10ms/20ms")).is_err(), "a tenth is the host's");
    }

    #[test]
    fn a_large_guarantee_leaves_less_room_beside_it() {
        // Dhall's effect: two small guarantees and one of nearly a whole processor miss on two processors under EDF.
        let small = [g("2ms/10ms"), g("2ms/10ms")];
        assert!(admit(2, 0.0, &small, g("19ms/20ms")).is_err());
        assert!(admit(2, 0.0, &small, g("5ms/20ms")).is_ok());
    }
}
