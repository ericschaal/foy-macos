//! Each gpudebug invocation owns a short-lived session. Embed on a clone so
//! discovery and shader queries read the *same* measurement, even on a busy GPU.
use super::*;
use std::io::{Read, Seek};
use std::os::unix::fs::PermissionsExt;
use std::time::Duration;
use unity_mac::run_bounded;

const LIMIT: u64 = 64 * 1024 * 1024;

pub struct Trace {
    scratch: tempfile::TempDir,
    path: PathBuf,
    pub(super) digest: Digest,
}

impl Trace {
    pub fn open(path: &Path) -> Result<Self> {
        let path = path.canonicalize()?;
        ensure!(
            path.extension().is_some_and(|ext| ext == "gputrace")
                && path.join("capture").symlink_metadata()?.is_file(),
            "expected a Metal .gputrace package"
        );
        let scratch = tempfile::Builder::new()
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir()?;
        let copy = scratch.path().canonicalize()?.join("frame.gputrace");
        ensure!(!copy.starts_with(&path), "scratch directory inside capture");
        let mut cp = Command::new("/bin/cp");
        ensure!(
            run_bounded(cp.arg("-cR").arg(path).arg(&copy), Duration::from_secs(180))?.success(),
            "cannot clone Metal capture"
        );
        // Metal deduplicates texture data with relative links inside the package.
        for item in WalkDir::new(&copy) {
            let item = item?;
            let ty = item.file_type();
            ensure!(
                ty.is_dir()
                    || ty.is_file()
                    || (ty.is_symlink()
                        && item.path().canonicalize()?.starts_with(&copy)
                        && item.path().is_file()),
                "invalid capture member {}",
                item.path().display()
            );
        }
        let capture = fs::File::open(copy.join("capture"))?;
        ensure!(capture.metadata()?.len() > 0, "empty Metal capture");
        let digest = Digest::read(capture)?;
        Ok(Self {
            scratch,
            path: copy,
            digest,
        })
    }

    pub(super) fn query(&self, commands: &[&str]) -> Result<Vec<Value>> {
        let mut out = tempfile::tempfile()?;
        let mut cmd = Command::new("/usr/bin/gpudebug");
        cmd.current_dir(self.scratch.path())
            .args(["--json", "--oneshot", "--timeout", "180", "-t"])
            .arg(&self.path)
            .arg("-o")
            .arg(self.scratch.path())
            .stdout(out.try_clone()?);
        for c in commands {
            cmd.args(["-c", c]);
        }
        ensure!(
            run_bounded(&mut cmd, Duration::from_secs(360))?.success(),
            "gpudebug failed"
        );
        ensure!(out.metadata()?.len() <= LIMIT, "oversized gpudebug report");
        out.rewind()?;
        let mut text = String::new();
        out.read_to_string(&mut text)?;
        documents(&text)
    }

    pub(super) fn collect(&self) -> Result<u32> {
        let docs = self.query(&[
            "profile",
            "profile run --gpu-state default --exec overlapping --embed",
            "wait",
            "profile",
        ])?;
        let sessions: Vec<_> = docs
            .iter()
            .filter(|v| v.get("sessions").is_some())
            .collect();
        let [before, after] = sessions.as_slice() else {
            anyhow::bail!("missing profile status")
        };
        let index = u32::try_from(
            before["sessions"]
                .as_u64()
                .context("missing profile count")?,
        )?;
        ensure!(
            after["state"] == "loaded"
                && after["sessions"] == u64::from(index) + 1
                && docs.iter().any(|d| d["success"] == true),
            "profile collection did not add one session"
        );
        Ok(index)
    }

    pub(super) fn load(&self, index: u32, commands: &[&str]) -> Result<Vec<Value>> {
        let load = format!("profile load {index}");
        let mut items = vec!["status", load.as_str(), "wait", "profile"];
        items.extend_from_slice(commands);
        let docs = self.query(&items)?;
        ensure!(
            docs.iter()
                .any(|d| d["state"] == "loaded" && d["loaded_session_index"] == index),
            "failed to load embedded profile {index}"
        );
        Ok(docs)
    }
}

// Xcode mixes compact and indented documents with status text. Command
// errors can appear on stdout with a successful process exit.
fn documents(s: &str) -> Result<Vec<Value>> {
    let clean = s.replace("\x1b[K", "");
    let mut rest = clean.trim();
    let mut docs = Vec::new();
    while !rest.is_empty() {
        if let Some(tail) = rest.strip_prefix("No active operations.") {
            rest = tail.trim_start();
            continue;
        }
        ensure!(
            rest.starts_with('{'),
            "unexpected gpudebug response: {}",
            rest.chars().take(200).collect::<String>()
        );
        let mut stream = serde_json::Deserializer::from_str(rest).into_iter::<Value>();
        let doc = stream.next().context("missing gpudebug response")??;
        ensure!(doc["success"] != false, "gpudebug failed: {doc}");
        docs.push(doc);
        rest = rest[stream.byte_offset()..].trim_start();
    }
    Ok(docs)
}

#[test]
fn debugger_does_not_hide_errors_inside_a_successful_process() -> Result<()> {
    assert_eq!(
        documents("{\n\"success\":true}\nNo active operations.\n{\"a\":\"}\"}")?.len(),
        2
    );
    for failure in ["{} error: missing shader", "{\"success\":false}", "{} {"] {
        assert!(documents(failure).is_err());
    }
    Ok(())
}
