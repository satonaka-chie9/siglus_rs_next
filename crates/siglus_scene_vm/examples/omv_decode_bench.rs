//! Times raw Theora decoding (and the plane repack path) for a real OMV file,
//! without the RGBA conversion or the streaming queue, to attribute movie
//! decode cost. Used when investigating movie stutter on slow CPUs.
//!
//! ```text
//! omv_decode_bench <path to .omv> [frames]
//! ```
use std::path::PathBuf;
use std::time::Instant;

use anyhow::{Context, Result};

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let path = PathBuf::from(
        args.next()
            .context("usage: omv_decode_bench <omv> [frames]")?,
    );
    let frames: usize = args.next().and_then(|v| v.parse().ok()).unwrap_or(120);

    let omv = siglus_assets::omv::OmvFile::open(&path)?;
    let reader = omv.open_embedded_ogg_reader(&path)?;
    let mut video_tf = siglus_omv_decoder::TheoraVideoStream::open(reader)?;
    let vinfo = video_tf.info();
    eprintln!(
        "frame {}x{} fps {} | omv display {}x{} theora_type {} fmt {} frame_time_us {}",
        vinfo.frame_width,
        vinfo.frame_height,
        vinfo.fps,
        omv.header.display_width,
        omv.header.display_height,
        omv.header.theora_type,
        vinfo.fmt,
        omv.header.frame_time_us,
    );

    let mut decoded = 0usize;
    let start = Instant::now();
    while decoded < frames {
        let Some(_) = video_tf.read_video_frame_with(|_| ())? else {
            break;
        };
        decoded += 1;
    }
    let raw = start.elapsed().as_secs_f64() * 1000.0 / decoded.max(1) as f64;
    eprintln!("raw theora decode: {raw:.2} ms/frame ({decoded} frames)");

    let mut video_tf =
        siglus_omv_decoder::TheoraVideoStream::open(omv.open_embedded_ogg_reader(&path)?)?;
    let mut decoded = 0usize;
    let start = Instant::now();
    while decoded < frames {
        let Some(_) = video_tf.read_video_frame()? else {
            break;
        };
        decoded += 1;
    }
    let packed = start.elapsed().as_secs_f64() * 1000.0 / decoded.max(1) as f64;
    eprintln!("decode + pack_plane copy: {packed:.2} ms/frame");
    Ok(())
}
