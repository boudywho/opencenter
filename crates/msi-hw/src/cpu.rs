//! CPU load, from `GetSystemTimes`.
//!
//! Deliberately not from the EC and not from the vendor stack: this is a standard
//! kernel counter, so it works on any machine and cannot be wrong about the model.
//! The calculation is a pure function of two samples so it is unit-testable.

/// One `GetSystemTimes` sample (100 ns units).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SysTimes {
    pub idle: u64,
    pub kernel: u64,
    pub user: u64,
}

impl SysTimes {
    /// Utilisation between two samples, in percent.
    ///
    /// `kernel` already includes `idle`, so busy = `(kernel - idle) + user`.
    pub fn load_percent(prev: SysTimes, now: SysTimes) -> u8 {
        let idle = now.idle.saturating_sub(prev.idle);
        let kernel = now.kernel.saturating_sub(prev.kernel);
        let user = now.user.saturating_sub(prev.user);
        let total = kernel.saturating_add(user);
        if total == 0 {
            return 0;
        }
        let busy = total.saturating_sub(idle);
        ((busy as u64 * 100) / total as u64).min(100) as u8
    }
}

#[cfg(windows)]
fn filetime_to_u64(ft: windows::Win32::Foundation::FILETIME) -> u64 {
    ((ft.dwHighDateTime as u64) << 32) | ft.dwLowDateTime as u64
}

/// Take a sample. `None` on non-Windows hosts.
#[allow(unsafe_code)]
pub fn sample() -> Option<SysTimes> {
    #[cfg(windows)]
    {
        use windows::Win32::Foundation::FILETIME;
        let mut idle = FILETIME::default();
        let mut kernel = FILETIME::default();
        let mut user = FILETIME::default();
        // SAFETY: three valid, correctly sized out-parameters.
        unsafe {
            windows::Win32::System::Threading::GetSystemTimes(
                Some(&mut idle),
                Some(&mut kernel),
                Some(&mut user),
            )
        }
        .ok()?;
        Some(SysTimes {
            idle: filetime_to_u64(idle),
            kernel: filetime_to_u64(kernel),
            user: filetime_to_u64(user),
        })
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// Convenience: sample, sleep, sample, return load. Blocks for `interval_ms`.
pub fn measure_blocking(interval_ms: u64) -> Option<u8> {
    let a = sample()?;
    std::thread::sleep(std::time::Duration::from_millis(interval_ms));
    let b = sample()?;
    Some(SysTimes::load_percent(a, b))
}

#[cfg(test)]
mod tests {
    use super::SysTimes;

    fn t(idle: u64, kernel: u64, user: u64) -> SysTimes {
        SysTimes { idle, kernel, user }
    }

    #[test]
    fn half_idle_is_fifty_percent() {
        // 100 ticks elapsed, 50 of them idle.
        assert_eq!(
            SysTimes::load_percent(t(0, 0, 0), t(50, 100, 0)),
            50
        );
    }

    #[test]
    fn fully_idle_is_zero() {
        assert_eq!(SysTimes::load_percent(t(0, 0, 0), t(100, 100, 0)), 0);
    }

    #[test]
    fn fully_busy_is_hundred() {
        assert_eq!(SysTimes::load_percent(t(0, 0, 0), t(0, 60, 40)), 100);
    }

    #[test]
    fn no_elapsed_time_is_zero_not_a_panic() {
        assert_eq!(SysTimes::load_percent(t(5, 5, 5), t(5, 5, 5)), 0);
    }

    #[test]
    fn counters_going_backwards_saturate() {
        assert_eq!(SysTimes::load_percent(t(10, 20, 30), t(5, 5, 5)), 0);
    }
}
