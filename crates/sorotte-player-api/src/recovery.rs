//! Recovery belongs to one logical stream. Adapters decide which observations
//! are trustworthy and how to reopen the physical player.
use std::{ops::Sub, time::Duration};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StallTimer<T>(pub T);

impl<T: Copy + PartialOrd + Sub<Output = Duration>> StallTimer<T> {
    /// A rejected reload also consumes an interval, avoiding a tight retry loop.
    pub fn due(&mut self, now: T, progress: bool, interval: Duration) -> bool {
        if progress || now < self.0 {
            self.0 = now;
            return false;
        }
        if now - self.0 < interval {
            return false;
        }
        self.0 = now;
        true
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RecoveryBudget {
    pub consecutive_attempts: usize,
    pub total_attempts: usize,
}

impl RecoveryBudget {
    pub fn try_retry(&mut self, consecutive_limit: usize, total_limit: usize) -> bool {
        if self.consecutive_attempts >= consecutive_limit || self.total_attempts >= total_limit {
            return false;
        }
        self.consecutive_attempts += 1;
        self.total_attempts += 1;
        true
    }

    /// A seek or a newly loaded player establishes a fresh baseline. Only
    /// subsequent advancement replenishes the consecutive retry allowance.
    pub fn observe_progress(&mut self, baseline: &mut f64, position: f64, threshold: f64) -> bool {
        if !position.is_finite() || position < *baseline + threshold {
            return false;
        }
        *baseline = position;
        self.consecutive_attempts = 0;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn timer_requires_a_full_quiet_interval_and_backs_off() {
        let t = Duration::from_secs;
        let mut timer = StallTimer(t(1));
        assert!(!timer.due(t(8), true, t(7)));
        assert!(!timer.due(t(14), false, t(7)));
        assert!(timer.due(t(15), false, t(7)));
        assert!(!timer.due(t(16), false, t(7)));
    }

    #[test]
    fn only_real_progress_restores_consecutive_attempts_and_never_total() {
        let mut budget = RecoveryBudget::default();
        let mut baseline = 10.0;
        assert!(budget.try_retry(1, 2));
        assert!(!budget.observe_progress(&mut baseline, 10.4, 0.5));
        assert!(!budget.try_retry(1, 2));
        assert!(budget.observe_progress(&mut baseline, 10.5, 0.5));
        assert!(budget.try_retry(1, 2));
        assert!(budget.observe_progress(&mut baseline, 11.0, 0.5));
        assert!(!budget.try_retry(1, 2));
    }
}
