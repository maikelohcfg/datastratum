use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub(super) struct Clock {
    boot: String,
    started: Instant,
    continuous: bool,
}
#[derive(Clone, Copy)]
pub(super) struct Now {
    pub wall: u64,
    pub ticks: u64,
}
#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Deadline {
    boot: String,
    issued: NowPair,
    end: NowPair,
}
#[derive(Clone, Serialize, Deserialize)]
struct NowPair {
    wall: u64,
    ticks: u64,
}

impl Clock {
    pub fn new() -> Self {
        let boot = boot_id().filter(|_| boot_millis().is_some());
        Self {
            continuous: boot.is_some(),
            boot: boot.unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
            started: Instant::now(),
        }
    }
    pub fn now(&self) -> Result<Now, &'static str> {
        let wall = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| "Clock unavailable.")?
            .as_millis();
        let ticks = if self.continuous {
            boot_millis().ok_or("Clock unavailable.")?
        } else {
            self.started.elapsed().as_millis() as u64
        };
        Ok(Now {
            wall: u64::try_from(wall).map_err(|_| "Clock unavailable.")?,
            ticks,
        })
    }
    pub fn deadline(&self, now: Now, duration: Duration) -> Deadline {
        let ms = duration.as_millis() as u64;
        Deadline {
            boot: self.boot.clone(),
            issued: NowPair {
                wall: now.wall,
                ticks: now.ticks,
            },
            end: NowPair {
                wall: now.wall.saturating_add(ms),
                ticks: now.ticks.saturating_add(ms),
            },
        }
    }
    pub fn remaining(&self, d: &Deadline, now: Now) -> u64 {
        if self.boot != d.boot || now.wall < d.issued.wall || now.ticks < d.issued.ticks {
            return 0;
        }
        d.end
            .wall
            .saturating_sub(now.wall)
            .min(d.end.ticks.saturating_sub(now.ticks))
    }
}
impl Deadline {
    pub fn expires(&self) -> Result<String, String> {
        let end =
            time::OffsetDateTime::from_unix_timestamp_nanos(i128::from(self.end.wall) * 1_000_000)
                .map_err(|_| "Invalid grant expiry.")?;
        end.format(&time::format_description::well_known::Rfc3339)
            .map_err(|_| "Invalid grant expiry.".into())
    }
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn boot_millis() -> Option<u64> {
    #[cfg(target_os = "macos")]
    let id = libc::CLOCK_MONOTONIC_RAW;
    #[cfg(target_os = "linux")]
    let id = libc::CLOCK_BOOTTIME;
    let mut ts = std::mem::MaybeUninit::uninit();
    // clock_gettime initializes ts on success. Both clocks advance while the OS sleeps.
    if unsafe { libc::clock_gettime(id, ts.as_mut_ptr()) } != 0 {
        return None;
    }
    let ts = unsafe { ts.assume_init() };
    Some(
        u64::try_from(ts.tv_sec).ok()?.checked_mul(1000)?
            + u64::try_from(ts.tv_nsec).ok()? / 1_000_000,
    )
}
#[cfg(target_os = "linux")]
fn boot_id() -> Option<String> {
    let id = std::fs::read_to_string("/proc/sys/kernel/random/boot_id").ok()?;
    Some(uuid::Uuid::parse_str(id.trim()).ok()?.to_string())
}
#[cfg(target_os = "macos")]
fn boot_id() -> Option<String> {
    let mut bytes = [0u8; 64];
    let mut len = bytes.len();
    // Fixed OS-provided boot identifier. sysctlbyname reports the bytes it initialized.
    let result = unsafe {
        libc::sysctlbyname(
            c"kern.bootsessionuuid".as_ptr(),
            bytes.as_mut_ptr().cast(),
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    if result != 0 {
        return None;
    }
    let id = std::str::from_utf8(bytes.get(..len)?)
        .ok()?
        .trim_end_matches('\0');
    Some(uuid::Uuid::parse_str(id).ok()?.to_string())
}
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn boot_millis() -> Option<u64> {
    None
}
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn boot_id() -> Option<String> {
    None
}
