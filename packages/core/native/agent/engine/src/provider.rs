//! Connection policy for one logical model request. The host owns the socket,
//! credential resolution, TLS validation, clock, random source and hook decisions.
#[derive(Debug, PartialEq)]
pub struct Decision {
    pub attempt: u32,
    pub delay: u32,
    pub retry: bool,
}

#[derive(Default)]
pub struct Reconnect {
    scope: Scope,
    attempts: u32,
    ordinary: u32,
    timeouts: u32,
    offline: u32,
    offline_since: Option<f64>,
}

#[derive(Default)]
enum Scope {
    #[default]
    Request,
    Session,
}

pub fn websocket_timeout(
    session: bool,
    websocket: bool,
    timeout: Option<f64>,
    default_timeout: f64,
) -> Option<f64> {
    (session && websocket).then_some(timeout.unwrap_or(default_timeout))
}

pub struct Failure {
    pub now: f64,
    pub offline: bool,
    pub timeout: bool,
    pub retryable: bool,
    pub retry_after: Option<f64>,
}

impl Reconnect {
    pub fn session() -> Self {
        Self {
            scope: Scope::Session,
            ..Self::default()
        }
    }

    /// An offline host has a separate elapsed-time budget. A refused connection
    /// reached a server and uses the ordinary attempt budget.
    pub fn next(&mut self, failure: Failure, random: f64) -> Option<Decision> {
        let resume = matches!(self.scope, Scope::Session)
            && failure.retryable
            && (failure.offline || failure.timeout);
        let offline = failure.offline && failure.retryable;
        let (counter, cap) = if resume {
            (&mut self.offline, 10_000)
        } else if offline {
            let since = self.offline_since.get_or_insert(failure.now);
            if failure.now - *since > 3_600_000.0 {
                return None;
            }
            (&mut self.offline, 30_000)
        } else {
            if self.ordinary >= 10 {
                return None;
            }
            (&mut self.ordinary, 10_000)
        };
        let base = (2_000_u32 << (*counter).min(4)).min(cap) as f64;
        *counter = counter.saturating_add(1);
        // Match Effect's nanosecond rounding before the final millisecond ceiling.
        let jitter = base * 0.8 * (1.0 - random) + base * 1.2 * random;
        let millis = if offline && !resume {
            jitter.min(30_000.0)
        } else {
            jitter.max(
                failure
                    .retry_after
                    .unwrap_or_default()
                    .clamp(0.0, 900_000.0),
            )
        };
        self.attempts = self.attempts.saturating_add(1);
        if failure.timeout && !resume {
            self.timeouts = self.timeouts.saturating_add(1);
        }
        Some(Decision {
            attempt: self.attempts.saturating_add(1),
            delay: ((millis * 1_000_000.0).round() / 1_000_000.0).ceil() as u32,
            retry: failure.retryable && self.timeouts <= 3,
        })
    }
}

/// A failed, potentially billable one-shot request must not be replayed unless
/// the provider explicitly asks or the request did not run.
pub fn not_run(kind: &str, status: Option<u32>, hint: &str, not_sent: bool, code: &str) -> bool {
    if kind == "ContentFilter" {
        return false;
    }
    if status.is_some_and(|value| value >= 400) {
        match hint {
            "true" => return true,
            "false" => return false,
            _ => {}
        }
    }
    match kind {
        "RateLimit" => true,
        "Provider" => matches!(status, Some(503 | 529)),
        "Network" => not_sent || matches!(code, "ECONNREFUSED" | "ENOTFOUND" | "EAI_AGAIN"),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn failure(now: f64, offline: bool) -> Failure {
        Failure {
            now,
            offline,
            timeout: false,
            retryable: true,
            retry_after: None,
        }
    }

    #[test]
    fn budgets_are_independent_and_reset_per_request() {
        let mut policy = Reconnect::default();
        for index in 0..10 {
            let step = policy.next(failure(0.0, false), 0.5).unwrap();
            assert_eq!(step.attempt, index + 2);
            assert_eq!(step.delay, (2000_u32 << index).min(10_000));
        }
        assert_eq!(policy.next(failure(0.0, false), 0.5), None);
        for now in [100.0, 200.0, 300.0, 400.0, 3_600_100.0] {
            assert!(policy.next(failure(now, true), 0.99).unwrap().delay <= 30_000);
        }
        assert_eq!(policy.next(failure(3_600_101.0, true), 0.0), None);
        assert_eq!(
            Reconnect::default()
                .next(failure(0.0, false), 0.5)
                .unwrap()
                .attempt,
            2
        );
    }

    #[test]
    fn timeout_and_provider_caps() {
        let mut policy = Reconnect::default();
        for index in 0..4 {
            let step = policy
                .next(
                    Failure {
                        timeout: true,
                        retry_after: Some(1e9),
                        ..failure(0.0, false)
                    },
                    0.4,
                )
                .unwrap();
            assert_eq!(step.delay, 900_000);
            assert_eq!(step.retry, index < 3);
        }
    }

    #[test]
    fn session_recovers_after_repeated_timeouts_and_a_long_network_outage() {
        let mut policy = Reconnect::session();
        for index in 0..50 {
            let mut lost = failure(f64::from(index) * 600_000.0, index % 2 == 0);
            lost.timeout = !lost.offline;
            let step = policy.next(lost, 0.5).unwrap();
            assert!(step.retry);
            assert_eq!(step.attempt, index + 2);
            assert!((2000..=10000).contains(&step.delay));
        }
        let mut delayed = failure(0.0, true);
        delayed.retry_after = Some(60_000.0);
        assert_eq!(policy.next(delayed, 0.5).unwrap().delay, 60_000);
        let mut refused = failure(0.0, true);
        refused.retryable = false;
        assert!(!policy.next(refused, 0.5).unwrap().retry);
        for _ in 0..9 {
            assert!(policy.next(failure(0.0, false), 0.5).unwrap().retry);
        }
        assert_eq!(policy.next(failure(0.0, false), 0.5), None);
    }

    #[test]
    fn no_replay_after_delivery_or_filtering() {
        assert!(!not_run("ContentFilter", Some(500), "true", false, ""));
        assert!(!not_run("Provider", Some(503), "false", false, ""));
        assert!(!not_run("Network", Some(200), "true", false, "ENETDOWN"));
        assert!(not_run("Network", None, "", true, ""));
        assert!(not_run("Provider", Some(529), "", false, ""));
        assert_eq!(websocket_timeout(true, false, None, 100.0), None);
        assert_eq!(websocket_timeout(false, true, None, 100.0), None);
        assert_eq!(websocket_timeout(true, true, Some(0.0), 100.0), Some(0.0));
    }
}
