//! Scratch tool: dump an original save's local streams for byte-level layout analysis.
use anyhow::{Context, Result};
use siglus_scene_vm::original_save;
use std::path::PathBuf;

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let path = PathBuf::from(args.next().context("usage: dump_local <save.sav> <out-prefix>")?);
    let prefix = args.next().unwrap_or_else(|| "/tmp/save".to_string());
    let (_header, env) = original_save::read_local_save_file(&path)?;
    std::fs::write(format!("{prefix}_local.bin"), &env.local_stream)?;
    std::fs::write(format!("{prefix}_local_ex.bin"), &env.local_ex_stream)?;
    eprintln!(
        "local={} local_ex={}",
        env.local_stream.len(),
        env.local_ex_stream.len()
    );
    Ok(())
}
