//! Turning whatever the user replied to into something Telegram accepts as a
//! sticker.
//!
//! Telegram's rules (Bot API 7.2+, where a set may mix formats):
//!
//! * static — PNG/WEBP, one side exactly 512 px, ≤ 512 KB
//! * video — WEBM/VP9, one side exactly 512 px, ≤ 3 s, ≤ 30 fps, no audio,
//!   ≤ 256 KB

use std::{
    path::{Path, PathBuf},
    process::Stdio,
};

use anyhow::{Context, Result, anyhow, bail};
use image::imageops::FilterType;
use teloxide::{
    net::Download,
    prelude::*,
    types::{FileId, Message, StickerFormat},
};
use tokio::process::Command;

use crate::config::Config;

pub const STICKER_SIDE: u32 = 512;
pub const STATIC_MAX_BYTES: u64 = 512 * 1024;
pub const VIDEO_MAX_BYTES: u64 = 256 * 1024;
pub const MAX_VIDEO_SECONDS: f64 = 3.0;

/// Which sticker format a piece of source media has to become.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaKind {
    Static,
    Video,
}

impl MediaKind {
    pub fn sticker_format(self) -> StickerFormat {
        match self {
            MediaKind::Static => StickerFormat::Static,
            MediaKind::Video => StickerFormat::Video,
        }
    }
}

#[derive(Debug, Clone)]
pub struct SourceMedia {
    pub file_id: FileId,
    pub kind: MediaKind,
}

/// Find usable media on a message: a photo, animation, video, or a document
/// whose MIME type or file name says it is one of those.
pub fn detect(msg: &Message) -> Option<SourceMedia> {
    if let Some(photos) = msg.photo() {
        // Photo sizes are ordered smallest first; the last one is the original.
        let photo = photos.last()?;
        return Some(SourceMedia {
            file_id: photo.file.id.clone(),
            kind: MediaKind::Static,
        });
    }
    if let Some(animation) = msg.animation() {
        return Some(SourceMedia {
            file_id: animation.file.id.clone(),
            kind: MediaKind::Video,
        });
    }
    if let Some(video) = msg.video() {
        return Some(SourceMedia {
            file_id: video.file.id.clone(),
            kind: MediaKind::Video,
        });
    }
    if let Some(document) = msg.document() {
        let mime = document
            .mime_type
            .as_ref()
            .map(|m| m.essence_str().to_owned());
        let name = document.file_name.as_deref().unwrap_or_default();
        let kind = document_kind(mime.as_deref(), name)?;
        return Some(SourceMedia {
            file_id: document.file.id.clone(),
            kind,
        });
    }
    None
}

/// Classify a document by MIME type, falling back to its file extension for
/// clients that send `application/octet-stream`.
fn document_kind(mime: Option<&str>, file_name: &str) -> Option<MediaKind> {
    // GIFs are animations, so they become video stickers rather than static.
    match mime {
        Some("image/gif")
        | Some("video/mp4")
        | Some("video/webm")
        | Some("video/quicktime")
        | Some("video/x-matroska") => return Some(MediaKind::Video),
        Some("image/png") | Some("image/jpeg") | Some("image/webp") | Some("image/bmp") => {
            return Some(MediaKind::Static);
        }
        _ => {}
    }

    let ext = Path::new(file_name)
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)?;
    match ext.as_str() {
        "gif" | "mp4" | "mkv" | "webm" | "mov" => Some(MediaKind::Video),
        "png" | "jpg" | "jpeg" | "webp" | "bmp" => Some(MediaKind::Static),
        _ => None,
    }
}

/// Download a Telegram file into `dir`, returning the local path.
pub async fn download(bot: &Bot, file_id: FileId, dir: &Path) -> Result<PathBuf> {
    let file = bot
        .get_file(file_id)
        .await
        .context("Telegram would not give me that file")?;

    let extension = Path::new(&file.path)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("bin");
    let dest = dir.join(format!("source.{extension}"));

    let mut sink = tokio::fs::File::create(&dest)
        .await
        .with_context(|| format!("creating {}", dest.display()))?;
    bot.download_file(&file.path, &mut sink)
        .await
        .context("downloading the file from Telegram")?;
    Ok(dest)
}

/// Scale an image to a sticker-sized PNG, falling back to lossy WEBP when the
/// PNG busts the 512 KB budget (noisy photos regularly do).
pub async fn convert_image(config: &Config, input: &Path, dir: &Path) -> Result<PathBuf> {
    let (input, dir) = (input.to_owned(), dir.to_owned());
    let png = tokio::task::spawn_blocking({
        let dir = dir.clone();
        move || resize_to_png(&input, &dir)
    })
    .await
    .context("image conversion task failed")??;

    if file_size(&png).await? <= STATIC_MAX_BYTES {
        return Ok(png);
    }

    for quality in [80, 60, 40] {
        let webp = dir.join(format!("sticker_q{quality}.webp"));
        let status = run_ffmpeg(
            config,
            &[
                "-y",
                "-hide_banner",
                "-loglevel",
                "error",
                "-i",
                &png.to_string_lossy(),
                "-c:v",
                "libwebp",
                "-quality",
                &quality.to_string(),
                &webp.to_string_lossy(),
            ],
        )
        .await;

        match status {
            Ok(()) if file_size(&webp).await? <= STATIC_MAX_BYTES => return Ok(webp),
            Ok(()) => continue,
            // No ffmpeg or no libwebp: nothing more we can do for this image.
            Err(e) => {
                tracing::warn!("WEBP fallback failed: {e:#}");
                break;
            }
        }
    }

    bail!(
        "that image is still over Telegram's 512 KB sticker limit after conversion — \
         try a smaller or less noisy picture"
    )
}

/// Decode, scale so the longest side is exactly 512 px, and re-encode as PNG.
fn resize_to_png(input: &Path, dir: &Path) -> Result<PathBuf> {
    let image = image::open(input).context("that doesn't look like an image I can read")?;
    let (width, height) = fit_sticker_box(image.width(), image.height());
    let resized = image.resize_exact(width, height, FilterType::Lanczos3);

    let out = dir.join("sticker.png");
    resized
        .save_with_format(&out, image::ImageFormat::Png)
        .context("encoding the sticker as PNG")?;
    Ok(out)
}

/// Telegram wants one side to be exactly 512 px and the other no larger, so
/// scale the longest side to 512 and keep the aspect ratio.
fn fit_sticker_box(width: u32, height: u32) -> (u32, u32) {
    if width == 0 || height == 0 {
        return (STICKER_SIDE, STICKER_SIDE);
    }
    if width >= height {
        let scaled = (u64::from(height) * u64::from(STICKER_SIDE)) / u64::from(width);
        (STICKER_SIDE, (scaled as u32).max(1))
    } else {
        let scaled = (u64::from(width) * u64::from(STICKER_SIDE)) / u64::from(height);
        ((scaled as u32).max(1), STICKER_SIDE)
    }
}

/// Duration of a video file, in seconds, via `ffprobe`.
pub async fn probe_duration(config: &Config, input: &Path) -> Result<f64> {
    let output = Command::new(&config.ffprobe_path)
        .args([
            "-v",
            "error",
            "-show_entries",
            "format=duration",
            "-of",
            "default=noprint_wrappers=1:nokey=1",
        ])
        .arg(input)
        .stdin(Stdio::null())
        .output()
        .await
        .with_context(|| format!("running {}", config.ffprobe_path.display()))?;

    if !output.status.success() {
        bail!(
            "ffprobe could not read that video: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }

    let text = String::from_utf8_lossy(&output.stdout);
    text.trim()
        .parse::<f64>()
        .map_err(|_| anyhow!("ffprobe reported no duration for that file"))
}

/// Encode a video sticker: VP9 in WEBM, 512 px on its longest side, silent, and
/// under 256 KB. Quality is stepped down until it fits the budget.
pub async fn convert_video(
    config: &Config,
    input: &Path,
    dir: &Path,
    trim_to: Option<f64>,
) -> Result<PathBuf> {
    // (CRF, fps) pairs, cheapest-looking loss first.
    const ATTEMPTS: [(u32, u32); 3] = [(34, 30), (42, 24), (50, 20)];

    let mut last_size = None;
    for (attempt, (crf, fps)) in ATTEMPTS.iter().enumerate() {
        let out = dir.join(format!("sticker_{attempt}.webm"));
        let scale = format!(
            "scale='if(gt(iw,ih),{side},-2)':'if(gt(iw,ih),-2,{side})',fps={fps}",
            side = STICKER_SIDE
        );

        let mut args: Vec<String> = vec![
            "-y".into(),
            "-hide_banner".into(),
            "-loglevel".into(),
            "error".into(),
            "-i".into(),
            input.to_string_lossy().into_owned(),
        ];
        if let Some(seconds) = trim_to {
            args.push("-t".into());
            args.push(format!("{seconds}"));
        }
        args.extend([
            "-vf".into(),
            scale,
            "-c:v".into(),
            "libvpx-vp9".into(),
            "-b:v".into(),
            "0".into(),
            "-crf".into(),
            crf.to_string(),
            "-pix_fmt".into(),
            "yuv420p".into(),
            // VP9 is slow by default; these keep a 3 s clip well under a second.
            "-deadline".into(),
            "good".into(),
            "-cpu-used".into(),
            "4".into(),
            "-row-mt".into(),
            "1".into(),
            // Stickers must be silent, and metadata only wastes bytes.
            "-an".into(),
            "-map_metadata".into(),
            "-1".into(),
            out.to_string_lossy().into_owned(),
        ]);

        let borrowed: Vec<&str> = args.iter().map(String::as_str).collect();
        run_ffmpeg(config, &borrowed).await?;

        let size = file_size(&out).await?;
        if size <= VIDEO_MAX_BYTES {
            return Ok(out);
        }
        tracing::debug!("video attempt {attempt} produced {size} bytes, retrying");
        last_size = Some(size);
    }

    bail!(
        "could not squeeze that video under Telegram's 256 KB sticker limit \
         (best attempt: {} KB) — try a shorter or simpler clip",
        last_size.unwrap_or(0) / 1024
    )
}

async fn run_ffmpeg(config: &Config, args: &[&str]) -> Result<()> {
    let output = Command::new(&config.ffmpeg_path)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .await
        .with_context(|| format!("running {}", config.ffmpeg_path.display()))?;

    if !output.status.success() {
        bail!(
            "ffmpeg failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(())
}

async fn file_size(path: &Path) -> Result<u64> {
    let meta = tokio::fs::metadata(path)
        .await
        .with_context(|| format!("reading {}", path.display()))?;
    Ok(meta.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The conversion tests below drive the real ffmpeg binary. They are the
    /// only way to check that what we produce actually satisfies Telegram's
    /// sticker rules, but they are skipped where ffmpeg is not installed.
    fn test_config() -> Config {
        Config {
            bot_token: "test".to_owned(),
            allowed_groups: vec![-1],
            db_path: PathBuf::from(":memory:"),
            ffmpeg_path: PathBuf::from("ffmpeg"),
            ffprobe_path: PathBuf::from("ffprobe"),
        }
    }

    async fn have_ffmpeg(config: &Config) -> bool {
        let ok = Command::new(&config.ffmpeg_path)
            .arg("-version")
            .stdin(Stdio::null())
            .output()
            .await
            .is_ok();
        if !ok {
            eprintln!("skipping: ffmpeg is not available");
        }
        ok
    }

    /// Ask ffprobe a single question about the first video stream.
    async fn probe(config: &Config, path: &Path, entries: &str) -> String {
        let output = Command::new(&config.ffprobe_path)
            .args([
                "-v",
                "error",
                "-select_streams",
                "v:0",
                "-show_entries",
                entries,
                "-of",
                "default=noprint_wrappers=1:nokey=1",
            ])
            .arg(path)
            .output()
            .await
            .expect("running ffprobe");
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    }

    #[tokio::test]
    async fn converted_images_meet_telegrams_static_sticker_rules() {
        let config = test_config();
        let dir = tempfile::tempdir().unwrap();

        // A 800x300 gradient, saved as PNG.
        let source = dir.path().join("input.png");
        let image = image::RgbImage::from_fn(800, 300, |x, y| {
            image::Rgb([(x % 256) as u8, (y % 256) as u8, 128])
        });
        image.save(&source).unwrap();

        let out = convert_image(&config, &source, dir.path()).await.unwrap();

        let converted = image::open(&out).unwrap();
        assert_eq!(converted.width(), STICKER_SIDE);
        assert_eq!(converted.height(), 192);
        assert!(std::fs::metadata(&out).unwrap().len() <= STATIC_MAX_BYTES);
    }

    #[tokio::test]
    async fn converted_videos_meet_telegrams_video_sticker_rules() {
        let config = test_config();
        if !have_ffmpeg(&config).await {
            return;
        }
        let dir = tempfile::tempdir().unwrap();

        // A 5-second 640x480 test pattern with an audio track, i.e. exactly the
        // kind of clip that has to be trimmed and stripped.
        let source = dir.path().join("input.mp4");
        run_ffmpeg(
            &config,
            &[
                "-y",
                "-hide_banner",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc=size=640x480:rate=30:duration=5",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:duration=5",
                "-c:v",
                "libx264",
                "-pix_fmt",
                "yuv420p",
                "-c:a",
                "aac",
                "-shortest",
                &source.to_string_lossy(),
            ],
        )
        .await
        .unwrap();

        let duration = probe_duration(&config, &source).await.unwrap();
        assert!(
            (4.9..5.2).contains(&duration),
            "unexpected source duration {duration}"
        );
        assert!(duration > MAX_VIDEO_SECONDS, "source should need trimming");

        let out = convert_video(&config, &source, dir.path(), Some(MAX_VIDEO_SECONDS))
            .await
            .unwrap();

        assert!(
            std::fs::metadata(&out).unwrap().len() <= VIDEO_MAX_BYTES,
            "sticker is over Telegram's 256 KB limit"
        );
        assert!(probe_duration(&config, &out).await.unwrap() <= MAX_VIDEO_SECONDS + 0.1);
        assert_eq!(probe(&config, &out, "stream=codec_name").await, "vp9");
        assert_eq!(probe(&config, &out, "stream=width").await, "512");
        assert_eq!(probe(&config, &out, "stream=height").await, "384");
        assert!(
            probe(&config, &out, "stream=r_frame_rate").await == "30/1",
            "frame rate should be capped at 30"
        );

        // Stickers must carry no audio.
        let audio = Command::new(&config.ffprobe_path)
            .args([
                "-v",
                "error",
                "-select_streams",
                "a",
                "-show_entries",
                "stream=index",
                "-of",
                "csv=p=0",
            ])
            .arg(&out)
            .output()
            .await
            .unwrap();
        assert!(
            String::from_utf8_lossy(&audio.stdout).trim().is_empty(),
            "sticker should have no audio stream"
        );
    }

    #[tokio::test]
    async fn untrimmed_short_videos_are_left_at_full_length() {
        let config = test_config();
        if !have_ffmpeg(&config).await {
            return;
        }
        let dir = tempfile::tempdir().unwrap();

        let source = dir.path().join("short.mp4");
        run_ffmpeg(
            &config,
            &[
                "-y",
                "-hide_banner",
                "-loglevel",
                "error",
                "-f",
                "lavfi",
                "-i",
                "testsrc=size=480x480:rate=25:duration=2",
                "-c:v",
                "libx264",
                "-pix_fmt",
                "yuv420p",
                &source.to_string_lossy(),
            ],
        )
        .await
        .unwrap();

        let out = convert_video(&config, &source, dir.path(), None)
            .await
            .unwrap();

        let duration = probe_duration(&config, &out).await.unwrap();
        assert!(
            (1.9..2.2).contains(&duration),
            "unexpected duration {duration}"
        );
        // Square input: both sides land on 512.
        assert_eq!(probe(&config, &out, "stream=width").await, "512");
        assert_eq!(probe(&config, &out, "stream=height").await, "512");
    }

    #[test]
    fn longest_side_becomes_exactly_512() {
        assert_eq!(fit_sticker_box(1024, 512), (512, 256));
        assert_eq!(fit_sticker_box(512, 1024), (256, 512));
        assert_eq!(fit_sticker_box(100, 100), (512, 512));
        // Small images are scaled up, since one side must be exactly 512.
        assert_eq!(fit_sticker_box(64, 32), (512, 256));
    }

    #[test]
    fn extreme_aspect_ratios_keep_at_least_one_pixel() {
        assert_eq!(fit_sticker_box(10_000, 1), (512, 1));
        assert_eq!(fit_sticker_box(1, 10_000), (1, 512));
    }

    #[test]
    fn degenerate_sizes_do_not_panic() {
        assert_eq!(fit_sticker_box(0, 0), (512, 512));
        assert_eq!(fit_sticker_box(0, 100), (512, 512));
    }

    #[test]
    fn documents_are_classified_by_mime_then_extension() {
        assert_eq!(
            document_kind(Some("image/png"), "x.png"),
            Some(MediaKind::Static)
        );
        assert_eq!(
            document_kind(Some("image/gif"), "x.gif"),
            Some(MediaKind::Video)
        );
        assert_eq!(
            document_kind(Some("video/mp4"), "x.mp4"),
            Some(MediaKind::Video)
        );
        // Unhelpful MIME type: fall back to the name.
        assert_eq!(
            document_kind(Some("application/octet-stream"), "clip.MKV"),
            Some(MediaKind::Video)
        );
        assert_eq!(document_kind(None, "picture.jpeg"), Some(MediaKind::Static));
        assert_eq!(document_kind(Some("application/pdf"), "doc.pdf"), None);
        assert_eq!(document_kind(None, "noextension"), None);
    }
}
