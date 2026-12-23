//! The iframe can report a completed seek without delivering frames.
use sorotte_player_api::recovery::{RecoveryBudget, StallTimer};
use std::{cell::RefCell, time::Duration};

#[derive(Default)]
struct EmbedRecovery {
    timer: Option<StallTimer<Duration>>,
    baseline: Option<f64>,
    budget: RecoveryBudget,
}

impl EmbedRecovery {
    fn observe(&mut self, now: Duration, playing: Option<f64>) -> u32 {
        let progress = if let Some(position) = playing {
            let baseline = self.baseline.get_or_insert(position);
            self.budget.observe_progress(baseline, position, 0.5)
        } else {
            self.baseline = None;
            false
        };
        let timer = self.timer.get_or_insert(StallTimer(now));
        if !timer.due(now, progress, Duration::from_secs(7)) {
            return 0;
        }
        if self.budget.try_retry(1, usize::MAX) {
            1
        } else {
            2
        }
    }
}

thread_local! {
    static RECOVERY: RefCell<EmbedRecovery> = RefCell::default();
}

/// A local reload, hidden tab or player seek is not evidence of progress.
#[unsafe(no_mangle)]
pub extern "C" fn reset_watch(new_selection: bool) {
    RECOVERY.with_borrow_mut(|r| {
        r.timer = None;
        r.baseline = None;
        if new_selection {
            r.budget = RecoveryBudget::default();
        }
    })
}

#[unsafe(no_mangle)]
pub extern "C" fn watch_embed(now: f64, position: f64, playing: bool) -> u32 {
    let Ok(now) = Duration::try_from_secs_f64(now) else {
        return 0;
    };
    RECOVERY
        .with_borrow_mut(|r| r.observe(now, (playing && position.is_finite()).then_some(position)))
}

#[unsafe(no_mangle)]
pub extern "C" fn embed_seek() {
    RECOVERY.with_borrow_mut(|r| r.baseline = None)
}
