//! Album art stays on the client. A slow file or HTTPS request never holds
//! up the audio stream, the render loop, or playback-state updates.
use anyhow::{Result, ensure};
use image::{ImageReader, RgbaImage};
use std::io::{Cursor, Read};
use std::path::Path;
use std::sync::mpsc::{self, Receiver, Sender};

const MAX_BYTES: u64 = 6 * 1024 * 1024;

pub struct Covers {
    generation: u64,
    request: Sender<(u64, String)>,
    result: Receiver<(u64, Option<RgbaImage>)>,
}

impl Covers {
    pub fn new(online: bool) -> Result<Self> {
        let (request, rx) = mpsc::channel::<(u64, String)>();
        let (tx, result) = mpsc::channel();
        std::thread::Builder::new()
            .name("cover-art".into())
            .spawn(move || {
                while let Ok(next) = rx.recv() {
                    let (generation, url) = rx.try_iter().last().unwrap_or(next);
                    let art = load(&url, online).ok();
                    if tx.send((generation, art)).is_err() {
                        break;
                    }
                }
            })?;
        Ok(Self {
            generation: 0,
            request,
            result,
        })
    }

    pub fn request(&mut self, url: &str) {
        self.generation = self.generation.wrapping_add(1);
        if !url.is_empty() {
            let _ = self.request.send((self.generation, url.to_owned()));
        }
    }

    pub fn poll(&self) -> Option<RgbaImage> {
        self.result
            .try_iter()
            .filter(|(id, _)| *id == self.generation)
            .last()
            .and_then(|(_, image)| image)
    }
}

fn load(url: &str, online: bool) -> Result<RgbaImage> {
    let bytes = if online && url.starts_with("https://") {
        let response = std::process::Command::new("curl")
            .args([
                "-q",
                "--silent",
                "--fail",
                "--location",
                "--proto",
                "=https",
                "--max-redirs",
                "3",
                "--max-filesize",
                &MAX_BYTES.to_string(),
                "--connect-timeout",
                "2",
                "--max-time",
                "5",
                "--url",
                url,
            ])
            .output()?;
        ensure!(response.status.success(), "cover unavailable");
        response.stdout
    } else {
        ensure!(url.starts_with("file://"), "unsupported artwork URL");
        let (path, host) = glib::filename_from_uri(url)?;
        ensure!(
            host.as_deref()
                .is_none_or(|h| h.is_empty() || h == "localhost"),
            "non-local file"
        );
        read(&path)?
    };
    decode(bytes)
}

fn read(path: &Path) -> Result<Vec<u8>> {
    use std::os::unix::fs::OpenOptionsExt;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)?;
    ensure!(file.metadata()?.is_file(), "expected an image file");
    let mut bytes = Vec::new();
    file.take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
    Ok(bytes)
}

pub fn local(path: &Path) -> Result<RgbaImage> {
    decode(read(path)?)
}

fn decode(bytes: Vec<u8>) -> Result<RgbaImage> {
    ensure!(bytes.len() as u64 <= MAX_BYTES, "cover exceeds 6 MiB");
    let mut reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(80 * 1024 * 1024);
    reader.limits(limits);
    let mut image = reader.decode()?;
    if image.width() > 512 || image.height() > 512 {
        image = image.thumbnail(512, 512);
    }
    Ok(image.into_rgba8())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_load_local_art_by_default() {
        for url in [
            "https://example.com/album.jpg",
            "file://remote/cover.png",
            "file:///dev/zero",
            "data:image/png;base64,abc",
        ] {
            assert!(load(url, false).is_err());
        }
    }

    #[test]
    fn decode_png() {
        let mut bytes = Vec::new();
        {
            let mut writer = png::Encoder::new(&mut bytes, 1, 1);
            writer.set_color(png::ColorType::Rgb);
            writer
                .write_header()
                .unwrap()
                .write_image_data(&[13, 42, 99])
                .unwrap();
        }
        let art = decode(bytes).unwrap();
        assert_eq!(art.as_raw(), &[13, 42, 99, 255]);
    }
}
