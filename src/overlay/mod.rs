//! Linux presentation for the text and album art normally drawn by iTunes.
mod art;
mod gl;
mod labels;
use crate::mpris::Track;
use anyhow::Result;
use gl::{Painter, Texture};
use image::RgbaImage;
use std::path::Path;
use std::time::Instant;

pub struct Overlay {
    painter: Painter,
    covers: art::Covers,
    track: Option<Track>,
    image: Option<RgbaImage>,
    label: Option<Texture>,
    stats: Option<Texture>,
    help: Option<Texture>,
    size: (i32, i32),
    visible_until: f64,
    pinned: bool,
    show_help: bool,
    show_stats: bool,
    last_tick: Instant,
    frames: u32,
    fps: u32,
}

impl Overlay {
    pub fn new(online: bool, pinned: bool, guide: bool, stats: bool) -> Result<Self> {
        Ok(Self {
            painter: Painter::new()?,
            covers: art::Covers::new(online)?,
            track: None,
            image: None,
            label: None,
            stats: None,
            help: None,
            size: (0, 0),
            visible_until: 0.,
            pinned,
            show_help: guide,
            show_stats: stats,
            last_tick: Instant::now(),
            frames: 0,
            fps: 0,
        })
    }

    pub fn toggle_info(&mut self, time: f64) {
        self.pinned = !(self.pinned || time < self.visible_until);
        self.visible_until = 0.;
    }

    pub fn toggle_help(&mut self) {
        self.show_help = !self.show_help;
    }
    pub fn toggle_stats(&mut self) {
        self.show_stats = !self.show_stats;
    }

    pub fn update(&mut self, track: Option<&Track>, time: f64, cover: Option<&Path>) -> Result<()> {
        if self.track.as_ref() == track {
            return Ok(());
        }
        if let Some(t) = track {
            let changed = self.track.as_ref().is_none_or(|old| !t.same_song(old));
            if changed {
                self.visible_until = time + 8.;
            }
            if let Some(path) = cover {
                self.image = Some(art::local(path)?);
            } else if changed || self.track.as_ref().is_none_or(|old| old.art != t.art) {
                // Browsers may update the same local filename for every video.
                self.image = None;
                self.covers.request(&t.art);
            }
        } else {
            self.visible_until = 0.;
            self.image = None;
        }
        self.track = track.cloned();
        self.label = None;
        Ok(())
    }

    pub fn draw(&mut self, width: i32, height: i32, time: f64) -> Result<()> {
        if self.size != (width, height) {
            self.size = (width, height);
            self.help = None;
            self.stats = None;
            self.label = None;
        }
        if self.track.is_some()
            && let Some(image) = self.covers.poll()
        {
            self.image = Some(image);
            self.label = None;
        }
        let scale = (f64::from(height.min(width)) / 720.).clamp(0.75, 4.);
        let margin = (scale * 11.).round() as i32;
        if self.pinned || time < self.visible_until {
            if self.label.is_none() {
                let surface = labels::track(
                    self.track.as_ref(),
                    self.image.as_ref(),
                    scale,
                    width - margin * 2,
                )?;
                self.label = Some(Texture::upload(surface)?);
            }
            let alpha = if self.pinned {
                1.
            } else {
                ((self.visible_until - time) * 1.5).clamp(0., 1.) as f32
            };
            self.painter
                .paint(self.label.as_ref().unwrap(), margin, margin, alpha);
        }
        if self.show_help {
            if self.help.is_none() {
                self.help = Some(Texture::upload(labels::help(width, height)?)?);
            }
            let texture = self.help.as_ref().unwrap();
            self.painter.paint(
                texture,
                (width - texture.width) / 2,
                (height - texture.height) / 2,
                1.,
            );
        }
        self.frames += 1;
        let elapsed = self.last_tick.elapsed().as_secs_f64();
        if elapsed >= 0.5 {
            self.fps = (f64::from(self.frames) / elapsed).round() as u32;
            self.frames = 0;
            self.last_tick = Instant::now();
            self.stats = None;
        }
        if self.show_stats && self.fps > 0 {
            if self.stats.is_none() {
                self.stats = Some(Texture::upload(labels::stats(self.fps, scale)?)?);
            }
            let texture = self.stats.as_ref().unwrap();
            self.painter.paint(
                texture,
                width - texture.width - margin,
                height - texture.height - margin,
                1.,
            );
        }
        Ok(())
    }
}
