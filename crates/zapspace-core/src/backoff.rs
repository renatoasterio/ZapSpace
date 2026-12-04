use std::time::Duration;

/// How a crashed or unreachable account is retried: exponentially slower, up
/// to a ceiling, with jitter so that several accounts that failed together do
/// not all come back at the same instant.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BackoffConfig {
    pub base: Duration,
    pub max: Duration,
    /// 0.2 means each delay is randomly 20% shorter or longer.
    pub jitter: f64,
}

impl Default for BackoffConfig {
    fn default() -> Self {
        Self { base: Duration::from_secs(1), max: Duration::from_secs(300), jitter: 0.2 }
    }
}

#[derive(Clone, Debug)]
pub struct Backoff {
    config: BackoffConfig,
    attempt: u32,
}

impl Backoff {
    pub fn new(config: BackoffConfig) -> Self {
        Self { config, attempt: 0 }
    }

    /// How many delays were handed out since the last [`Backoff::reset`].
    pub fn attempt(&self) -> u32 {
        self.attempt
    }

    /// The delay before the next attempt.
    pub fn next_delay(&mut self) -> Duration {
        let exponent = self.attempt.min(30);
        self.attempt = self.attempt.saturating_add(1);
        let raw = self.config.base.saturating_mul(1u32 << exponent).min(self.config.max);
        let spread = 1.0 + self.config.jitter.clamp(0.0, 1.0) * (fastrand::f64() * 2.0 - 1.0);
        raw.mul_f64(spread).min(self.config.max)
    }

    /// Forget the failures: the connection proved stable.
    pub fn reset(&mut self) {
        self.attempt = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn exact() -> BackoffConfig {
        BackoffConfig { base: Duration::from_secs(1), max: Duration::from_secs(60), jitter: 0.0 }
    }

    #[test]
    fn delays_double_up_to_the_ceiling() {
        let mut backoff = Backoff::new(exact());
        let delays: Vec<_> = (0..9).map(|_| backoff.next_delay().as_secs()).collect();
        assert_eq!(delays, [1, 2, 4, 8, 16, 32, 60, 60, 60]);
        assert_eq!(backoff.attempt(), 9);
    }

    #[test]
    fn reset_starts_over() {
        let mut backoff = Backoff::new(exact());
        backoff.next_delay();
        backoff.next_delay();
        backoff.reset();
        assert_eq!(backoff.attempt(), 0);
        assert_eq!(backoff.next_delay(), Duration::from_secs(1));
    }

    #[test]
    fn jitter_stays_inside_its_band_and_never_exceeds_the_ceiling() {
        let config = BackoffConfig { jitter: 0.25, ..exact() };
        for _ in 0..200 {
            let mut backoff = Backoff::new(config);
            let first = backoff.next_delay().as_secs_f64();
            assert!((0.75..=1.25).contains(&first), "{first}");
            for _ in 0..20 {
                assert!(backoff.next_delay() <= config.max);
            }
        }
    }

    #[test]
    fn a_huge_number_of_failures_does_not_overflow() {
        let mut backoff = Backoff::new(exact());
        for _ in 0..200 {
            assert!(backoff.next_delay() <= Duration::from_secs(60));
        }
    }
}
