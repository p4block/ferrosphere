//! Rasterize only when text, artwork or the display scale changes.
use crate::mpris::Track;
use anyhow::Result;
use cairo::{Context, Format, ImageSurface};
use glib::translate::{ToGlibPtr, from_glib_full};
use image::RgbaImage;
use pango::{FontDescription, Layout, Weight};

unsafe extern "C" {
    fn pango_cairo_create_layout(context: *mut cairo::ffi::cairo_t)
    -> *mut pango::ffi::PangoLayout;
    fn pango_cairo_show_layout(
        context: *mut cairo::ffi::cairo_t,
        layout: *mut pango::ffi::PangoLayout,
    );
}

fn canvas(w: f64, h: f64) -> Result<(ImageSurface, Context)> {
    let surface = ImageSurface::create(Format::ARgb32, w.ceil() as i32, h.ceil() as i32)?;
    let cr = Context::new(&surface)?;
    Ok((surface, cr))
}

fn text(cr: &Context, label: &str, x: f64, cy: f64, width: f64, px: f64, bold: bool) {
    if width <= 1. || label.is_empty() {
        return;
    }
    // SAFETY: Pango returns a new ref. The Cairo context and layout remain
    // valid for both draw calls. Plain text avoids interpreting tags.
    let layout: Layout = unsafe { from_glib_full(pango_cairo_create_layout(cr.to_raw_none())) };
    let mut font = FontDescription::new();
    font.set_family("Sans");
    font.set_weight(if bold { Weight::Bold } else { Weight::Medium });
    font.set_absolute_size(px * f64::from(pango::SCALE));
    layout.set_font_description(Some(&font));
    layout.set_width((width * f64::from(pango::SCALE)) as i32);
    layout.set_single_paragraph_mode(true);
    layout.set_ellipsize(pango::EllipsizeMode::End);
    layout.set_text(&label.replace(['\0', '\n', '\r', '\t'], " "));
    let y = (cy - f64::from(layout.pixel_size().1) / 2.).round();
    for (offset, light, alpha) in [(1., 0., 0.9), (0., 1., if bold { 1. } else { 0.94 })] {
        cr.set_source_rgba(light, light, light, alpha);
        cr.move_to(x.round() + offset, y + offset);
        unsafe {
            pango_cairo_show_layout(cr.to_raw_none(), layout.to_glib_none().0);
        }
    }
}

fn cover(cr: &Context, art: &RgbaImage, max_width: i32, max_height: i32) -> Result<f64> {
    // MPRIS can provide a widescreen video thumbnail, a portrait or a
    // square sleeve. Fit the full image and frame only the painted area.
    let (w, h) = (art.width() as i32, art.height() as i32);
    let (mw, mh) = (max_width - 2, max_height - 2);
    let (width, height) = if w * mh > h * mw {
        (mw, ((h * mw + w / 2) / w).max(1))
    } else {
        (((w * mh + h / 2) / h).max(1), mh)
    };
    let mut pixels = image::imageops::thumbnail(art, width as u32, height as u32).into_raw();
    for rgba in pixels.as_chunks_mut::<4>().0 {
        rgba.swap(0, 2);
        let alpha = u16::from(rgba[3]);
        for v in &mut rgba[..3] {
            *v = ((u16::from(*v) * alpha + 127) / 255) as u8;
        }
    }
    let cover = ImageSurface::create_for_data(pixels, Format::ARgb32, width, height, width * 4)?;
    let y = f64::from((max_height - height - 2) / 2);
    cr.set_source_rgba(1., 1., 1., 0.85);
    cr.rectangle(0., y, f64::from(width + 2), f64::from(height + 2));
    cr.fill()?;
    cr.set_source_surface(&cover, 1., y + 1.)?;
    cr.paint()?;
    Ok(f64::from(width + 2))
}

pub fn track(
    record: Option<&Track>,
    image: Option<&RgbaImage>,
    scale: f64,
    available: i32,
) -> Result<ImageSurface> {
    let height = (58. * scale).round().max(20.);
    let width = (540. * scale).min(f64::from(available)).max(1.);
    let (surface, cr) = canvas(width, height)?;
    let mut x = 1.;
    if let Some(art) = image {
        let max_width = (width * 0.45).floor().max(3.) as i32;
        let drawn = cover(&cr, art, max_width, height as i32)?;
        x = drawn + (9. * scale).round();
    }
    let mut lines = Vec::new();
    if let Some(t) = record {
        for line in [&t.title, &t.artist, &t.album] {
            if !line.is_empty() {
                lines.push(line.as_str());
            }
        }
        if lines.is_empty() && !t.player.is_empty() {
            lines.push(&t.player);
        }
    }
    if lines.is_empty() {
        lines.push("No track information");
    }
    let line_height = 17. * scale;
    let cy = height * 0.5 - (lines.len() - 1) as f64 * line_height * 0.5;
    for (i, line) in lines.iter().enumerate() {
        let px = if i == 0 { 14. } else { 13. };
        text(
            &cr,
            line,
            x,
            cy + i as f64 * line_height,
            width - x - 2.,
            px * scale,
            i == 0,
        );
    }
    cr.status()?;
    Ok(surface)
}

pub fn stats(fps: u32, scale: f64) -> Result<ImageSurface> {
    let (surface, cr) = canvas(92. * scale, 24. * scale)?;
    text(
        &cr,
        &format!("{fps} fps"),
        1.,
        12. * scale,
        88. * scale,
        14. * scale,
        true,
    );
    Ok(surface)
}

pub fn help(width: i32, height: i32) -> Result<ImageSurface> {
    let rows = [
        ("M", "Next mode"),
        ("P", "New color palette"),
        ("C", "Cycle modes with tracks"),
        ("N / E", "Show clouds / change lifetime"),
        ("L", "Lock camera"),
        ("X", "Freeze motion"),
        ("A / S", "More / fewer particles"),
        ("+ / − / R", "Raise / lower / reset sensitivity"),
        ("I", "Track information"),
        ("F", "Frame rate"),
        ("F11", "Fullscreen"),
        ("?", "Close this guide"),
        ("Esc", "Quit"),
    ];
    let scale = (f64::from(height) / 540.)
        .min(f64::from(width) / 430.)
        .min(2.5);
    let (surface, cr) = canvas(394. * scale, 456. * scale)?;
    cr.set_source_rgba(0., 0., 0., 0.76);
    cr.paint()?;
    let label = |s, x, y, px, bold| {
        text(
            &cr,
            s,
            x * scale,
            y * scale,
            (370. - x) * scale,
            px * scale,
            bold,
        )
    };
    label("Ferrosphere", 24., 34., 21., true);
    for (i, (key, action)) in rows.into_iter().enumerate() {
        let cy = 78. + i as f64 * 29.;
        label(key, 24., cy, 14., true);
        label(action, 116., cy, 15., false);
    }
    cr.status()?;
    Ok(surface)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rasterizes_utf8_cover_and_long_titles() {
        let t = Track {
            title: "Café · 東京".repeat(200),
            artist: "Týr".into(),
            ..Default::default()
        };
        let cover = RgbaImage::from_pixel(15, 15, image::Rgba([15, 23, 99, 255]));
        let label = track(Some(&t), Some(&cover), 1., 370).unwrap();
        assert_eq!(label.width(), 370);
        label
            .with_data(|bytes| {
                assert_eq!(&bytes[(370 + 1) * 4..(370 + 2) * 4], &[99, 23, 15, 255]);
                assert!(
                    bytes
                        .chunks(370 * 4)
                        .any(|line| line[65 * 4..].iter().any(|b| *b != 0))
                );
            })
            .unwrap();
    }

    #[test]
    fn keeps_video_portrait_and_square_proportions() -> Result<()> {
        for (w, h, expected) in [(160, 90, 102.), (90, 160, 34.), (64, 64, 58.)] {
            let (_, cr) = canvas(240., 58.)?;
            let art = RgbaImage::from_pixel(w, h, image::Rgba([1, 2, 3, 255]));
            assert_eq!(cover(&cr, &art, 220, 58)?, expected);
        }
        Ok(())
    }
}
