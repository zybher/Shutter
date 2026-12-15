use std::path::PathBuf;
use std::sync::mpsc::{self, Sender};
use std::sync::OnceLock;

use crate::platform;

struct SaveJob {
    width: u32,
    height: u32,
    pixels: Vec<u8>,
    is_bgra: bool,
}

static SAVER_TX: OnceLock<Sender<SaveJob>> = OnceLock::new();

fn sender() -> &'static Sender<SaveJob> {
    SAVER_TX.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<SaveJob>();
        std::thread::Builder::new()
            .name("shutter-saver".into())
            .spawn(move || {
                while let Ok(mut job) = rx.recv() {
                    if job.is_bgra {
                        for px in job.pixels.chunks_exact_mut(4) {
                            px.swap(0, 2);
                            px[3] = 255;
                        }
                    }
                    let _ = save_png_atomic(job.width, job.height, job.pixels);
                }
            })
            .expect("spawn saver thread");
        tx
    })
}

/// Queues an RGBA8 screenshot to be saved as a PNG on a background worker thread.
pub fn save_async(width: u32, height: u32, rgba: Vec<u8>) {
    let _ = sender().send(SaveJob {
        width,
        height,
        pixels: rgba,
        is_bgra: false,
    });
}

/// Queues a BGRA8 screenshot (swizzles on the background worker so UI thread pays 0 ms).
pub fn save_bgra_async(width: u32, height: u32, bgra: Vec<u8>) {
    let _ = sender().send(SaveJob {
        width,
        height,
        pixels: bgra,
        is_bgra: true,
    });
}

fn next_screenshot_path() -> PathBuf {
    let dir = platform::screenshots_dir();
    let _ = std::fs::create_dir_all(&dir);
    let (y, mo, d, h, mi, s) = platform::local_timestamp();
    let stem = format!("Screenshot {:04}-{:02}-{:02} {:02}{:02}{:02}", y, mo, d, h, mi, s);
    let first = dir.join(format!("{stem}.png"));
    if !first.exists() {
        return first;
    }
    for n in 2..1000 {
        let candidate = dir.join(format!("{stem} ({n}).png"));
        if !candidate.exists() {
            return candidate;
        }
    }
    first
}

fn save_png_atomic(width: u32, height: u32, rgba: Vec<u8>) -> Result<PathBuf, String> {
    use image::codecs::png::{CompressionType, FilterType, PngEncoder};
    use image::ImageEncoder;

    let t0 = std::time::Instant::now();
    let target = next_screenshot_path();
    let tmp = target.with_extension("png.tmp");
    let file = std::fs::File::create(&tmp).map_err(|e| e.to_string())?;
    let writer = std::io::BufWriter::new(file);
    let enc = PngEncoder::new_with_quality(writer, CompressionType::Fast, FilterType::Sub);
    enc.write_image(&rgba, width, height, image::ExtendedColorType::Rgba8)
        .map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, &target).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        e.to_string()
    })?;
    crate::bench::record_png_save(t0.elapsed().as_secs_f32() * 1000.0);
    Ok(target)
}
