//! Linux sleep/resume (`org.freedesktop.login1.Manager.PrepareForSleep`) and session-unlock
//! (`ScreenSaver.ActiveChanged`) power event subscription.

use cbx_model::{PlatformError, PowerEvent};
use cbx_plat_system::{PowerEventCallback, PowerSubscriptionGuard};

/// Stateful line parser for `dbus-monitor` signal output.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct DbusPowerLineParser {
    pending_kind: Option<PendingSignal>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PendingSignal {
    PrepareForSleep,
    ScreenSaverActiveChanged,
}

impl DbusPowerLineParser {
    pub const fn new() -> Self {
        Self { pending_kind: None }
    }

    /// Feeds one line of `dbus-monitor` output and emits a [`PowerEvent`] when a wake or unlock
    /// signal (`boolean false`) completes.
    pub fn feed_line(&mut self, line: &str) -> Option<PowerEvent> {
        let trimmed = line.trim();
        if trimmed.contains("member=PrepareForSleep") {
            self.pending_kind = Some(PendingSignal::PrepareForSleep);
            return None;
        }
        if trimmed.contains("member=ActiveChanged") {
            self.pending_kind = Some(PendingSignal::ScreenSaverActiveChanged);
            return None;
        }
        if let Some(kind) = self.pending_kind {
            if trimmed == "boolean false" {
                self.pending_kind = None;
                return Some(match kind {
                    PendingSignal::PrepareForSleep => PowerEvent::SystemResumed,
                    PendingSignal::ScreenSaverActiveChanged => PowerEvent::SessionUnlocked,
                });
            }
            if trimmed == "boolean true" || trimmed.starts_with("signal ") {
                self.pending_kind = None;
            }
        }
        None
    }
}

#[cfg(target_os = "linux")]
pub fn subscribe_power_events(
    callback: PowerEventCallback,
) -> Result<PowerSubscriptionGuard, PlatformError> {
    use std::io::{BufRead, BufReader};
    use std::process::{Command, Stdio};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};

    let child = match Command::new("dbus-monitor")
        .args([
            "--system",
            "type='signal',interface='org.freedesktop.login1.Manager',member='PrepareForSleep'",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(child) => child,
        Err(err) => {
            tracing::debug!(error = %err, "dbus-monitor unavailable; degrading power listener to noop");
            return Ok(PowerSubscriptionGuard::noop());
        }
    };

    let mut child = child;
    let Some(stdout) = child.stdout.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return Ok(PowerSubscriptionGuard::noop());
    };

    let stop = Arc::new(AtomicBool::new(false));
    let stop_worker = Arc::clone(&stop);
    let child_arc = Arc::new(Mutex::new(child));

    let _ = std::thread::Builder::new()
        .name("cbx-linux-power-monitor".to_owned())
        .spawn(move || {
            let mut reader = BufReader::new(stdout);
            let mut parser = DbusPowerLineParser::new();
            let mut line = String::new();
            while !stop_worker.load(Ordering::Acquire) {
                line.clear();
                match reader.read_line(&mut line) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        if let Some(ev) = parser.feed_line(&line) {
                            callback(ev);
                        }
                    }
                }
            }
        });

    Ok(PowerSubscriptionGuard::new(move || {
        stop.store(true, Ordering::Release);
        if let Ok(mut guard) = child_arc.lock() {
            let _ = guard.kill();
            let _ = guard.wait();
        }
    }))
}

#[cfg(not(target_os = "linux"))]
pub fn subscribe_power_events(
    _callback: PowerEventCallback,
) -> Result<PowerSubscriptionGuard, PlatformError> {
    Ok(PowerSubscriptionGuard::noop())
}
