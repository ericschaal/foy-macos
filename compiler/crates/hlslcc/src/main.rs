//! Translate one stripped DXBC stage and write its Metal source and binding contract.
use anyhow::{Context, Result, ensure};
use std::{
    env,
    fs::File,
    io::{Read, Write},
};
fn main() -> Result<()> {
    let mut args = env::args_os().skip(1);
    let path = args.next().context("usage: hlslcc FILE.dxbc")?;
    ensure!(args.next().is_none(), "usage: hlslcc FILE.dxbc");
    let mut bytes = Vec::new();
    File::open(path)?
        .take(32 * 1024 * 1024 + 1)
        .read_to_end(&mut bytes)?;
    let result = hlslcc::translate(&bytes)?;
    let mut out = std::io::stdout().lock();
    serde_json::to_writer_pretty(&mut out, &result)?;
    writeln!(out)?;
    Ok(())
}
