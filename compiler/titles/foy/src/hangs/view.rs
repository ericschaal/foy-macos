//! Concise console rendering of the redacted summary only.

use serde_json::Value;

fn cpu(value: &Value) -> String {
    value["cpu_percent"]
        .as_f64()
        .map_or_else(|| "unavailable".into(), |n| format!("{n:.2}%"))
}

fn memory(value: &Value) -> String {
    let Some(n) = value.as_u64() else {
        return "unavailable".into();
    };
    let digits = n.to_string();
    let mut result = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i != 0 && (digits.len() - i).is_multiple_of(3) {
            result.push(',');
        }
        result.push(c);
    }
    result + " MiB"
}

fn path(branch: &Value) -> String {
    let mut leaf = "";
    let mut native = None;
    let mut managed = None;
    for frame in branch["frames"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
    {
        leaf = frame;
        if frame.contains('!') && !frame.starts_with("system!") {
            native = Some(frame);
            if !frame.starts_with("unity!") && !frame.starts_with("mono!") {
                managed = Some(frame);
            }
        }
    }
    let caller = managed.or(native).unwrap_or(leaf);
    match (caller == leaf, leaf.contains('!')) {
        (true, true) => leaf.into(),
        (false, true) => format!("{caller} … {leaf}"),
        (true, false) => "symbols unavailable".into(),
        (false, false) => format!("{caller} … unknown"),
    }
}

pub fn describe(report: &Value) -> String {
    let sample = &report["sample"];
    let mut lines = Vec::new();
    let mut line = |name: &str, text: String| lines.push(format!("{name:<19}{text}"));
    line(
        "Main queue delay",
        report["main_delay_ms"].as_f64().map_or_else(
            || "unavailable".into(),
            |n| format!("{:.3} s at capture", n / 1000.0),
        ),
    );
    line(
        "Process CPU",
        format!(
            "{} during stall, {} before (100% = one core)",
            cpu(&report["stall"]),
            cpu(&report["preceding"])
        ),
    );
    line(
        "Memory",
        format!(
            "{}, recent peak {}",
            memory(&report["physical_footprint_mib"]),
            memory(&report["recent_peak_mib"])
        ),
    );
    let status = if sample["complete"] == true {
        "Complete".into()
    } else {
        format!(
            "Partial, {}",
            sample["status"]
                .as_str()
                .unwrap_or_default()
                .replace('_', " ")
        )
    };
    let threads = &sample["threads"];
    let unit = if threads == 1 { "thread" } else { "threads" };
    line("Thread sample", format!("{status}. {threads} {unit}"));
    let managed = &sample["managed"];
    if managed["matched"] != 0 {
        line(
            "C# lookup",
            format!(
                "{} of {} matched locations resolved",
                managed["resolved"], managed["matched"]
            ),
        );
    } else if let Some(status @ ("malformed" | "invalidated")) = managed["status"].as_str() {
        line("C# lookup", format!("unavailable, {status} index"));
    }
    for branch in sample["representative_main_stacks"]
        .as_array()
        .into_iter()
        .flatten()
    {
        line(
            "Main thread",
            format!(
                "{}/{} samples  {}",
                branch["samples"],
                sample["main_samples"],
                path(branch)
            ),
        );
    }
    for (role, name) in [
        ("graphics", "Graphics"),
        ("metal_submission", "Metal submission"),
        ("job", "Job workers"),
        ("background_job", "Background jobs"),
        ("finalizer", "Finalizer"),
    ] {
        let group = &sample["workers"][role];
        if let Some(top) = group["dominant_stacks"].get(0) {
            let count = if group["threads"] == 1 {
                "1 thread".into()
            } else {
                format!("{}/{} threads", top["threads"], group["threads"])
            };
            line(name, format!("{count}  {}", path(top)));
        }
    }
    lines.join("\n")
}
