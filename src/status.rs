use chrono::{DateTime, Local};
use std::collections::VecDeque;
use std::sync::{LazyLock, Mutex};

const RECENT_ERRORS: usize = 20;

#[derive(Clone)]
pub struct Status {
    pub started: DateTime<Local>,
    pub last_run: Option<DateTime<Local>>,
    pub processed: u64,
    pub failed: u64,
    pub errors_total: u64,
    pub recent_errors: VecDeque<(DateTime<Local>, String)>,
}

static STATUS: LazyLock<Mutex<Status>> = LazyLock::new(|| {
    Mutex::new(Status { started: Local::now(), last_run: None, processed: 0, failed: 0, errors_total: 0, recent_errors: VecDeque::new() })
});

fn with<T>(f: impl FnOnce(&mut Status) -> T) -> T {
    f(&mut STATUS.lock().unwrap_or_else(|e| e.into_inner()))
}

pub fn snapshot() -> Status {
    with(|s| s.clone())
}

pub fn record_error(message: String) {
    with(|s| {
        s.errors_total += 1;
        if s.recent_errors.len() == RECENT_ERRORS {
            s.recent_errors.pop_back();
        }
        s.recent_errors.push_front((Local::now(), message));
    })
}

pub fn errors_total() -> u64 {
    with(|s| s.errors_total)
}

pub fn document_done(errors_before: u64) {
    with(|s| {
        if s.errors_total > errors_before {
            s.failed += 1;
        } else {
            s.processed += 1;
        }
        s.last_run = Some(Local::now());
    })
}

pub fn run_finished() {
    with(|s| s.last_run = Some(Local::now()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_documents_by_errors_logged_while_processing() {
        let before = errors_total();
        document_done(before);
        let before = errors_total();
        record_error("boom".into());
        document_done(before);
        for i in 0..RECENT_ERRORS + 5 {
            record_error(format!("e{}", i));
        }
        let s = snapshot();
        assert!(s.processed >= 1 && s.failed >= 1);
        assert_eq!(s.recent_errors.len(), RECENT_ERRORS);
        assert_eq!(s.recent_errors[0].1, format!("e{}", RECENT_ERRORS + 4));
        assert!(s.last_run.is_some());
    }
}
