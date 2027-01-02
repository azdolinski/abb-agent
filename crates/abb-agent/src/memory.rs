//! Advisory only. MemAvailable is a system-wide estimate, not an allocation
//! guarantee or a cgroup limit. Other backup buffers need memory too.
use crate::ui;

fn available(meminfo: &str) -> Option<u64> {
    let line = meminfo.lines().find_map(|s| s.strip_prefix("MemAvailable:"))?;
    line.trim().strip_suffix("kB")?.trim().parse::<u64>().ok()?.checked_mul(1024)
}

#[derive(Default)]
pub struct Estimate {
    bytes: Option<u64>,
    partial: bool,
}

impl Estimate {
    // All prepared volumes stay alive during the upload. Each filesystem
    // allocates on demand, up to its own limit.
    pub fn add(&mut self, measured: Option<u64>, limit_mib: u32) {
        if let Some(bytes) = measured {
            let capped = bytes.min(u64::from(limit_mib) << 20);
            self.bytes = Some(self.bytes.unwrap_or(0).saturating_add(capped));
        } else {
            self.partial = true;
        }
    }

    fn summary(&self, available: Option<u64>) -> Option<(bool, String)> {
        let bytes = self.bytes?;
        let partial = if self.partial { " (partial estimate)" } else { "" };
        let need = format!("~{} for orphan capture{partial}", ui::size(bytes));
        let Some(free) = available else {
            return Some((true, format!("MemAvailable unknown · {need}")));
        };
        // At least 80% of MemAvailable. Avoid division by zero and overflow.
        let warn = bytes > 0 && bytes >= free - free / 5;
        let note = if warn { " · low available RAM for orphan capture" } else { "" };
        Some((warn, format!("{} available · {need}{note}", ui::size(free))))
    }

    pub fn report(&self) -> Option<(bool, String)> {
        self.bytes?;
        self.summary(std::fs::read_to_string("/proc/meminfo").ok().and_then(|s| available(&s)))
    }

    pub fn log(&self) {
        if let Some((warn, line)) = self.report() {
            eprintln!("{}RAM: {line}", if warn { "warning: " } else { "" });
            if warn {
                ui::step(ui::Mark::Warn, &line);
            }
        }
    }
}

#[test]
fn uses_available_kib_only() {
    assert_eq!(available("MemFree: 1 kB\nMemAvailable:   4096 kB\nSwapFree: 99 kB"), Some(4 << 20));
    for invalid in ["MemTotal: 42 kB", "MemAvailable: -1 kB", "MemAvailable: 4 MB", "MemAvailable: 18446744073709551615 kB"] {
        assert_eq!(available(invalid), None);
    }
}

#[test]
fn combines_volumes_without_reserving_the_configured_maximum() {
    let mut ram = Estimate::default();
    assert!(ram.summary(Some(0)).is_none());
    ram.add(Some(3 << 20), 1024);
    assert!(!ram.summary(Some(5 << 20)).unwrap().0);
    ram.add(Some(20 << 20), 1);
    let (warn, text) = ram.summary(Some(5 << 20)).unwrap();
    assert!(warn && text.contains("4.0 MiB"));
    assert!(!ram.summary(Some((5 << 20) + 1)).unwrap().0);
    assert!(ram.summary(Some(0)).unwrap().0);
    assert!(ram.summary(None).unwrap().1.contains("unknown"));
    ram.add(None, 1);
    assert!(ram.summary(Some(5 << 20)).unwrap().1.contains("partial"));
}
