//! The host CPU probe: where a report's `cpu_model` comes from. Every source
//! yields raw text; [`detect_cpu_model`] is the one place it is normalized.

/// Normalize raw CPU model text by stripping and collapsing whitespace.
fn normalize_cpu_model(raw: &str) -> Option<String> {
    let trimmed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed)
    }
}

/// The raw value of the first non-blank `<label>: value` line in
/// `/proc/cpuinfo`- or `lscpu`-shaped text (`model name` / `Model name`).
#[cfg(any(target_os = "linux", test))]
fn labelled_model<'a>(content: &'a str, label: &str) -> Option<&'a str> {
    content
        .lines()
        .filter(|line| line.starts_with(label))
        .filter_map(|line| line.split_once(':'))
        .map(|(_, model)| model)
        .find(|model| !model.trim().is_empty())
}

/// The stdout of a probe command, `None` when it cannot start or exits non-zero.
#[cfg(any(target_os = "linux", target_os = "macos", test))]
fn probe_stdout(program: &str, args: &[&str]) -> Option<String> {
    let output = std::process::Command::new(program)
        .args(args)
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Detect the host CPU model name, trimmed and whitespace-collapsed.
///
/// One policy for every source, the same as `detect_cpu_model` in
/// `scripts/baseline-fingerprint.py`: each source is best-effort, a source
/// that is absent, fails or yields nothing falls through to the next, and the
/// result is `None` only when every source did. It never errors and never
/// invents a value. Sources, in order: `/proc/cpuinfo` (Linux x86), `lscpu`
/// (Linux ARM), `sysctl -n machdep.cpu.brand_string` (macOS),
/// `PROCESSOR_IDENTIFIER` (Windows).
pub fn detect_cpu_model() -> Option<String> {
    host_cpu_model().and_then(|raw| normalize_cpu_model(&raw))
}

/// The first source that yields a non-blank model, raw: not yet normalized.
fn host_cpu_model() -> Option<String> {
    #[cfg(target_os = "linux")]
    {
        std::fs::read_to_string("/proc/cpuinfo")
            .ok()
            .and_then(|content| labelled_model(&content, "model name").map(str::to_owned))
            .or_else(|| {
                probe_stdout("lscpu", &[])
                    .and_then(|out| labelled_model(&out, "Model name").map(str::to_owned))
            })
    }
    #[cfg(target_os = "macos")]
    {
        probe_stdout("sysctl", &["-n", "machdep.cpu.brand_string"])
    }
    #[cfg(target_os = "windows")]
    {
        std::env::var("PROCESSOR_IDENTIFIER").ok()
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
    {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cpuinfo_and_lscpu_text_yield_the_first_non_empty_model() {
        let model = |content, label| labelled_model(content, label).and_then(normalize_cpu_model);
        assert_eq!(
            model(
                "processor\t: 0\nmodel name\t:   \nmodel name\t: AMD EPYC 7763  64-Core\n",
                "model name"
            ),
            Some("AMD EPYC 7763 64-Core".to_string())
        );
        assert_eq!(
            model("processor\t: 0\nCPU part\t: 0xd0c\n", "model name"),
            None
        );
        assert_eq!(
            model(
                "Architecture: aarch64\nModel name:   Neoverse-N1\n",
                "Model name"
            ),
            Some("Neoverse-N1".to_string())
        );
        assert_eq!(model("Architecture: aarch64\n", "Model name"), None);
    }

    #[test]
    fn a_probe_that_cannot_start_is_none_not_an_error() {
        assert_eq!(probe_stdout("relate-no-such-probe-binary", &[]), None);
    }

    #[test]
    fn normalize_cpu_model_collapses_whitespace_and_rejects_empty() {
        assert_eq!(normalize_cpu_model("   "), None);
        assert_eq!(normalize_cpu_model(""), None);
        assert_eq!(
            normalize_cpu_model("  AMD   EPYC  7763 \n 64-Core   Processor  "),
            Some("AMD EPYC 7763 64-Core Processor".into())
        );
    }
}
