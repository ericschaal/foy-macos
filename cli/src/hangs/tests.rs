//! Synthetic input only. These tests never inspect the user's Logs directory.

use super::*;
use crate::profile::test_profile;
use std::{fs, os::unix::fs::symlink};

const HEAD: &str = "UnityPort local hang report v1
UTC 20260512-112233, game PID 54321, threshold 8000 ms
Elapsed ms, main queue delay ms, cumulative process CPU ms, physical footprint MiB
";
const HISTORY: &str = "1000, 100, 1000, 1000
2000, 200, 2000, 2100
3000, 200, 3500, 1850
4000, 995, 4700, 1010
6000, 2995, 4900, 1020
8000, 4995, 4950, 1030
10000, 6995, 5000, 1040
12000, 8995, 5100, 1050
";
const GRAPH: &str = "Sampling process 54321 for 2 seconds
Sampling completed, processing symbols...
Analysis of sampling PrivateLabel (pid 54321) every 10 milliseconds
Process:         PrivateLabel [54321]
Path:            /Users/PrivateLabel/Hidden

Call graph:
    12 Thread_4321   DispatchQueue_1: com.apple.main-thread  (serial)
    + 12 PrivateLabel  (in UnityPlayer.dylib) + 2  [0x1004]
    +   9 ???  (in UnityPlayer.dylib)  load address 0x1000 + 0x28  [0x1028]
    +   ! 9 nanosleep  (in libsystem_c.dylib) + 1  [0xabcd]
    +   3 ???  (in libmonobdwgc-2.0.dylib) + 10  [0x202c]
    +     3 PrivateLabel  (in <unknown binary>)  [0xabcdef]
    12 Thread_4322   PrivateLabel
    + 12 PrivateLabel  (in UnityPlayer.dylib) + 10  [0x1038]
Total number in stack (recursive counted multiple, when >=5):
  10 PrivateLabel

Binary Images:
   0x1000 - 0x11ff +UnityPlayer.dylib (0) <01234567-1111-2222-3333-444444444444> /Users/PrivateLabel/lib
   0x2000 - 0x21ff +libmonobdwgc-2.0.dylib (0) <99999999-AAAA-BBBB-CCCC-DDDDDDDDDDDD> /Users/PrivateLabel/lib
";
const END: &str = "\nUnityPort sample exit status 0\n";

fn sample(body: &str) -> Result<Value> {
    let dir = tempfile::tempdir()?;
    let full = format!("{HEAD}{HISTORY}{body}");
    let path = dir.path().join("PrivateLabel");
    fs::write(&path, full)?;
    let report = summarize(dir.path(), Some(&path), &test_profile(), dir.path())?;
    for text in [report.to_string(), describe(&report)] {
        for private in [
            "PrivateLabel",
            "54321",
            "20260512",
            "Thread_",
            "/Users",
            "0x",
        ] {
            assert!(!text.contains(private));
        }
    }
    Ok(report)
}

#[test]
fn reports_separate_main_branches_and_cpu_windows() -> Result<()> {
    let result = sample(&format!("{GRAPH}{END}"))?;
    assert_eq!(result["main_delay_ms"], 8995);
    assert_eq!(result["recent_peak_mib"], 2100);
    assert_eq!(
        result["stall"],
        json!({"cpu_percent":5.0,"duration_ms":8000})
    );
    assert_eq!(
        result["preceding"],
        json!({"cpu_percent":125.0,"duration_ms":2000})
    );
    let graph = &result["sample"];
    assert_eq!(graph["complete"], true);
    assert_eq!(graph["unknown_main_frame_nodes"], 1);
    assert_eq!(
        graph["symbols"],
        json!({"unity":"missing_dsym","mono":"missing_dsym"})
    );
    assert_eq!(
        graph["representative_main_stacks"],
        json!([
            {"samples":9,"frames":["unity","unity","system!nanosleep"]},
            {"samples":3,"frames":["unity","mono","unknown"]},
        ])
    );
    let text = describe(&result);
    for expected in [
        "8.995 s",
        "5.00%",
        "125.00%",
        "1,050 MiB",
        "9/12",
        "nanosleep",
        "Complete",
    ] {
        assert!(text.contains(expected));
    }
    Ok(())
}

#[test]
fn workers_group_by_raw_location_before_redaction_and_limit_top_stacks() -> Result<()> {
    let mut extra = String::new();
    for (i, address) in [1, 1, 2, 3, 4].into_iter().enumerate() {
        extra.push_str(&format!("    12 Thread_{i}: Job.worker {i}\n    + 12 PrivateLabel (in PrivateLabel) [0x{address}]\n    +    12 semaphore_wait_trap (in libsystem_kernel.dylib) [0xa]\n"));
    }
    extra.push_str("    12 Thread_10: Finalizer\n    12 Thread_11: Job.worker 9 PrivateLabel\n");
    let result = sample(&GRAPH.replace("Total number", &(extra + "Total number")))?;
    let workers = &result["sample"]["workers"];
    assert_eq!(workers["job"]["threads"], 5);
    assert_eq!(workers["job"]["distinct_stacks"], 4);
    let stacks = &workers["job"]["dominant_stacks"];
    assert_eq!(stacks.as_array().map(Vec::len), Some(3));
    assert_eq!(
        stacks[0],
        json!({"threads":2,"samples":24,"frames":["other","system!semaphore_wait_trap"]})
    );
    assert_eq!(workers["finalizer"]["dominant_stacks"], json!([]));
    let text = describe(&result);
    assert!(text.contains("Job workers") && text.contains("2/5 threads"));
    Ok(())
}

#[test]
fn partial_samples_keep_history_and_pid_mismatches_discard_all_stacks() -> Result<()> {
    for (body, reason) in [
        (GRAPH.to_owned(), "missing_footer"),
        (
            format!("{GRAPH}\nUnityPort sample exit status -1\n"),
            "sampler_failed",
        ),
        (
            format!("{}{END}", GRAPH.replace("Binary Images:", "")),
            "incomplete_sample",
        ),
        (
            format!("{}{END}", GRAPH.replace("pid 54321", "pid 99")),
            "pid_mismatch",
        ),
    ] {
        let result = sample(&body)?;
        assert_eq!(result["sample"]["status"], reason);
        assert_eq!(result["sample"]["complete"], false);
        assert_eq!(result["readings"], 8);
        if reason == "pid_mismatch" {
            assert_eq!(result["sample"]["threads"], 0);
        }
    }
    let dir = tempfile::tempdir()?;
    let sources = SymbolSources {
        root: dir.path(),
        profile: &test_profile(),
        cache: dir.path(),
    };
    let report = parse(&sources, HEAD, true)?;
    assert_eq!(report["sample"]["status"], "size_limit");
    assert!(report["stall"].is_null());
    for tail in [
        "1000, 1, 200, 1\n11000, 10001, 300, 1\n",
        "1000, 1, 200, 1\n2000, 1001, 100, 1\n",
    ] {
        let report = parse(&sources, &format!("{HEAD}{tail}"), false)?;
        assert!(report["stall"].is_null());
    }
    Ok(())
}

#[test]
fn latest_skips_links_and_invalid_input_errors_contain_no_paths() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let selected = dir.path().join("Hang-a.sample.txt");
    let link = dir.path().join("Hang-PrivateLabel.sample.txt");
    fs::write(&selected, HEAD)?;
    fs::write(dir.path().join("other.log"), "invalid")?;
    symlink(&selected, &link)?;
    assert_eq!(latest(dir.path()), Some(selected.clone()));
    let sources = SymbolSources {
        root: dir.path(),
        profile: &test_profile(),
        cache: dir.path(),
    };
    for path in [&link, &dir.path().join("PrivateLabel")] {
        assert!(
            summarize(dir.path(), Some(path), sources.profile, dir.path())
                .is_err_and(|e| !e.to_string().contains("PrivateLabel"))
        );
    }
    for text in [
        GRAPH.to_owned(),
        HEAD.replace("v1", "v2"),
        format!("{HEAD}1, 1, 1, 1\n1, 1, 1, 1\n"),
    ] {
        assert!(parse(&sources, &text, false).is_err());
    }
    Ok(())
}
