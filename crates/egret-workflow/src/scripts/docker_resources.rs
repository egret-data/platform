//! Docker runner resource values (package #17a): Docker's size spelling and
//! the operator's ceilings, `workflow.docker.max_resources`.

use super::RunnerSpec;

/// Bytes in a Docker size string: digits (optionally one decimal point) then
/// an optional unit `b`, `k`, `m`, `g` or `t` with an optional trailing `b` or
/// `ib`, case-insensitive, binary multiples (`1g` is 2^30) -- Docker's own
/// `RAMInBytes`. A bare number is bytes. `None` for anything else, including
/// a sign (`-1` is handled by the caller where it is meaningful) and a value
/// that overflows `u64`.
pub fn parse_bytes(raw: &str) -> Option<u64> {
    let s = raw.trim();
    let split = s
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(s.len());
    let (num, unit) = s.split_at(split);
    if num.is_empty() || num.matches('.').count() > 1 {
        return None;
    }
    let multiplier: u64 = match unit.to_ascii_lowercase().as_str() {
        "" | "b" => 1,
        "k" | "kb" | "kib" => 1 << 10,
        "m" | "mb" | "mib" => 1 << 20,
        "g" | "gb" | "gib" => 1 << 30,
        "t" | "tb" | "tib" => 1 << 40,
        _ => return None,
    };
    let bytes = num.parse::<f64>().ok()? * multiplier as f64;
    if !bytes.is_finite() || bytes >= u64::MAX as f64 {
        return None;
    }
    Some(bytes as u64)
}

/// `cpus` in thousandths of a CPU (`1.5` is `1500`). Positive and finite.
pub fn parse_cpus(raw: &str) -> Option<u64> {
    let n = raw.trim().parse::<f64>().ok()?;
    if !n.is_finite() || n <= 0.0 {
        return None;
    }
    let milli = (n * 1000.0).round();
    if milli < 1.0 || milli >= u64::MAX as f64 {
        return None;
    }
    Some(milli as u64)
}

/// One ceiling: the operator's spelling (what the daemon is given) and its
/// comparable value.
type Ceiling = Option<(String, u64)>;

/// The operator's ceilings (`workflow.docker.max_resources`), parsed once at
/// start so a malformed one stops the runner instead of failing a task.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DockerCaps {
    cpus: Ceiling,
    memory: Ceiling,
    memory_swap: Ceiling,
    memory_reservation: Ceiling,
    shm_size: Ceiling,
}

impl DockerCaps {
    /// Parse the configured ceilings. `Err` names the key and the value.
    pub fn from_config(cfg: &egret_config::DockerMaxResources) -> Result<Self, String> {
        let caps = Self {
            cpus: ceiling("cpus", &cfg.cpus, parse_cpus)?,
            memory: ceiling("memory", &cfg.memory, parse_bytes)?,
            memory_swap: ceiling("memory_swap", &cfg.memory_swap, parse_bytes)?,
            memory_reservation: ceiling(
                "memory_reservation",
                &cfg.memory_reservation,
                parse_bytes,
            )?,
            shm_size: ceiling("shm_size", &cfg.shm_size, parse_bytes)?,
        };
        if let (Some((_, memory)), Some((_, swap))) = (&caps.memory, &caps.memory_swap) {
            if swap < memory {
                return Err(
                    "max_resources.memory_swap must not be below max_resources.memory \
                     (swap is memory plus swap)"
                        .to_string(),
                );
            }
        }
        Ok(caps)
    }

    /// `spec` with every author value above its ceiling lowered to it. A value
    /// at or below the ceiling is kept exactly as written; an absent value
    /// stays absent; one that cannot be compared (`-1` unlimited swap, a
    /// string the parser does not read) fails closed to the ceiling.
    pub fn clamp(&self, spec: &RunnerSpec) -> RunnerSpec {
        RunnerSpec {
            cpu: lower(&spec.cpu, &self.cpus, parse_cpus),
            memory: lower(&spec.memory, &self.memory, parse_bytes),
            memory_swap: lower(&spec.memory_swap, &self.memory_swap, parse_bytes),
            memory_reservation: lower(
                &spec.memory_reservation,
                &self.memory_reservation,
                parse_bytes,
            ),
            shm_size: lower(&spec.shm_size, &self.shm_size, parse_bytes),
            ..spec.clone()
        }
    }
}

fn ceiling(
    what: &str,
    raw: &Option<String>,
    parse: fn(&str) -> Option<u64>,
) -> Result<Ceiling, String> {
    match raw {
        None => Ok(None),
        Some(s) => parse(s)
            .map(|n| Some((s.clone(), n)))
            .ok_or_else(|| format!("max_resources.{what} '{s}' is not a valid value")),
    }
}

fn lower(value: &Option<String>, cap: &Ceiling, parse: fn(&str) -> Option<u64>) -> Option<String> {
    match (value, cap) {
        (Some(v), Some((cap_text, cap_n))) => match parse(v) {
            Some(n) if n <= *cap_n => Some(v.clone()),
            _ => Some(cap_text.clone()),
        },
        (v, _) => v.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scripts::{RunnerKind, RunnerSpec};

    fn spec() -> RunnerSpec {
        RunnerSpec::defaults(RunnerKind::Docker)
    }

    fn caps(f: impl FnOnce(&mut egret_config::DockerMaxResources)) -> DockerCaps {
        let mut cfg = egret_config::DockerMaxResources::default();
        f(&mut cfg);
        DockerCaps::from_config(&cfg).expect("valid ceilings")
    }

    #[test]
    fn parse_bytes_reads_dockers_spelling() {
        for (raw, want) in [
            ("512", 512),
            ("512b", 512),
            ("1k", 1024),
            ("1kb", 1024),
            ("1KiB", 1024),
            ("256m", 256 << 20),
            ("512MB", 512 << 20),
            ("2g", 2 << 30),
            ("1.5g", 3 << 29),
            ("1t", 1 << 40),
            (" 64m ", 64 << 20),
        ] {
            assert_eq!(parse_bytes(raw), Some(want), "{raw}");
        }
    }

    #[test]
    fn parse_bytes_refuses_what_is_not_a_size() {
        for raw in [
            "",
            "m",
            "-1",
            "1x",
            "1.2.3g",
            "1e3",
            "abc",
            "1 gb",
            "99999999999t",
        ] {
            assert_eq!(parse_bytes(raw), None, "{raw}");
        }
    }

    #[test]
    fn parse_cpus_is_millicpus_and_positive() {
        assert_eq!(parse_cpus("1.5"), Some(1500));
        assert_eq!(parse_cpus("2"), Some(2000));
        assert_eq!(parse_cpus("0.25"), Some(250));
        for raw in ["0", "-1", "nan", "inf", "x", ""] {
            assert_eq!(parse_cpus(raw), None, "{raw}");
        }
    }

    /// No ceilings configured: the spec comes back untouched.
    #[test]
    fn no_caps_clamps_nothing() {
        let author = RunnerSpec {
            cpu: Some("64".into()),
            memory: Some("9t".into()),
            shm_size: Some("1t".into()),
            ..spec()
        };
        assert_eq!(DockerCaps::default().clamp(&author), author);
    }

    /// A value above its ceiling is lowered to the ceiling, as written by the
    /// operator; a value at or below it is left exactly as the author wrote it.
    #[test]
    fn a_value_above_its_ceiling_is_lowered_and_one_below_is_kept() {
        let c = caps(|m| {
            m.cpus = Some("2".into());
            m.memory = Some("2g".into());
            m.memory_swap = Some("3g".into());
            m.memory_reservation = Some("1g".into());
            m.shm_size = Some("256m".into());
        });
        let above = RunnerSpec {
            cpu: Some("8".into()),
            memory: Some("16g".into()),
            memory_swap: Some("32g".into()),
            memory_reservation: Some("4g".into()),
            shm_size: Some("1g".into()),
            ..spec()
        };
        let got = c.clamp(&above);
        assert_eq!(got.cpu.as_deref(), Some("2"));
        assert_eq!(got.memory.as_deref(), Some("2g"));
        assert_eq!(got.memory_swap.as_deref(), Some("3g"));
        assert_eq!(got.memory_reservation.as_deref(), Some("1g"));
        assert_eq!(got.shm_size.as_deref(), Some("256m"));

        let below = RunnerSpec {
            cpu: Some("1.5".into()),
            memory: Some("512MB".into()),
            memory_swap: Some("1g".into()),
            memory_reservation: Some("256m".into()),
            shm_size: Some("64m".into()),
            ..spec()
        };
        assert_eq!(c.clamp(&below), below, "below the ceiling: untouched");
    }

    /// `memorySwap: -1` is unlimited swap, above every ceiling; with no swap
    /// ceiling it passes through (nothing bounds it).
    #[test]
    fn unlimited_swap_is_lowered_to_a_swap_ceiling_and_passes_without_one() {
        let author = RunnerSpec {
            memory: Some("1g".into()),
            memory_swap: Some("-1".into()),
            ..spec()
        };
        let capped = caps(|m| m.memory_swap = Some("2g".into()));
        assert_eq!(capped.clamp(&author).memory_swap.as_deref(), Some("2g"));
        assert_eq!(
            DockerCaps::default().clamp(&author).memory_swap.as_deref(),
            Some("-1")
        );
    }

    /// An absent author value is NOT filled from the ceiling (spec §3.1: a
    /// ceiling lowers what the author wrote; it does not invent a limit).
    #[test]
    fn an_absent_value_is_not_filled_from_the_ceiling() {
        let c = caps(|m| m.memory = Some("2g".into()));
        assert_eq!(c.clamp(&spec()).memory, None);
    }

    /// A value the ceiling cannot be compared with fails closed to the ceiling.
    #[test]
    fn an_unparseable_value_fails_closed_to_the_ceiling() {
        let c = caps(|m| m.memory = Some("2g".into()));
        let author = RunnerSpec {
            memory: Some("lots".into()),
            ..spec()
        };
        assert_eq!(c.clamp(&author).memory.as_deref(), Some("2g"));
    }

    #[test]
    fn a_malformed_ceiling_is_refused_at_start() {
        let cfg = egret_config::DockerMaxResources {
            memory: Some("lots".into()),
            ..Default::default()
        };
        let err = DockerCaps::from_config(&cfg).expect_err("malformed");
        assert!(err.contains("max_resources.memory"), "{err}");
        assert!(err.contains("lots"), "{err}");
    }

    #[test]
    fn a_swap_ceiling_below_the_memory_ceiling_is_refused_at_start() {
        let cfg = egret_config::DockerMaxResources {
            memory: Some("2g".into()),
            memory_swap: Some("1g".into()),
            ..Default::default()
        };
        let err = DockerCaps::from_config(&cfg).expect_err("swap < memory");
        assert!(err.contains("memory_swap"), "{err}");
    }
}
