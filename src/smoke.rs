//! Integration coverage for a user-supplied runtime. Never download it
//! during builds, packaging, or tests.
use crate::{
    apple::{Engine, RenderData},
    assets,
    audio::Audio,
    display::Display,
    mpris::Track,
    overlay::Overlay,
    timing::FrameClock,
};
use anyhow::Result;

// Two runs with the same seed can still diverge in the native particle
// simulation. Compare the GL state on either side of the same overlay draw.
fn overlay_state() -> impl std::fmt::Debug + PartialEq {
    use gl::*;
    let get = |name| {
        let mut value = 0;
        // All queries passed to this closure return a single integer.
        unsafe { GetIntegerv(name, &mut value) };
        value
    };
    let mut viewport = [0; 4];
    let active = get(ACTIVE_TEXTURE);
    let unit_zero = unsafe {
        GetIntegerv(VIEWPORT, viewport.as_mut_ptr());
        ActiveTexture(TEXTURE0);
        let bindings = [TEXTURE_BINDING_2D, SAMPLER_BINDING].map(get);
        ActiveTexture(active as u32);
        bindings
    };
    (
        viewport,
        active,
        unit_zero,
        [
            CURRENT_PROGRAM,
            VERTEX_ARRAY_BINDING,
            TEXTURE_BINDING_2D,
            UNPACK_ALIGNMENT,
            UNPACK_ROW_LENGTH,
        ]
        .map(get),
        [
            BLEND_SRC_RGB,
            BLEND_DST_RGB,
            BLEND_SRC_ALPHA,
            BLEND_DST_ALPHA,
            BLEND_EQUATION_RGB,
            BLEND_EQUATION_ALPHA,
        ]
        .map(get),
        [BLEND, CULL_FACE, DEPTH_TEST, SCISSOR_TEST, STENCIL_TEST].map(get),
    )
}

#[test]
#[ignore = "requires a cached iTunes service and offscreen desktop OpenGL 3.3"]
fn renders_magnetosphere() -> Result<()> {
    let path = std::env::var_os("FERROSPHERE_TEST_SERVICE").map(std::path::PathBuf::from);
    let service = assets::obtain(path.as_deref(), None, true)?;
    let display = Display::new(320, 180, true, false)?;
    let first = Track {
        title: "First".into(),
        artist: "Test player".into(),
        ..Default::default()
    };
    let second = Track {
        title: "Second".into(),
        ..first.clone()
    };
    {
        let mut engine = Engine::new(&service, 320, 180, 1)?;
        let mut overlay = Overlay::new(false, false, false, false)?;
        let mut audio = Audio::new(None, true, None, 1.)?;
        let mut data = RenderData::default();
        let mut clock = FrameClock::new(60.);
        for f in 0..180 {
            let (time, samples) = clock.tick();
            let track = if f < 100 { &first } else { &second };
            engine.playback(!(60..75).contains(&f), Some(track));
            if f == 35 {
                engine.reshape(240, 136);
            }
            if f == 55 {
                engine.reshape(320, 180);
            }
            assert!(audio.next(samples, &mut data)?);
            engine.draw(time, (time * 1000.) as u32, &data);
            let uncovered = (f == 0).then(|| display.read_rgb(320, 180));
            let state = overlay_state();
            overlay.update(Some(track), time, None)?;
            if f == 20 || f == 90 {
                overlay.toggle_help();
            }
            overlay.draw(320, 180, time)?;
            assert_eq!(
                state,
                overlay_state(),
                "overlay leaked GL state on frame {f}"
            );
            if let Some(pixels) = uncovered {
                assert!(pixels != display.read_rgb(320, 180), "overlay did not draw");
            }
            assert_eq!(unsafe { gl::GetError() }, gl::NO_ERROR);
            display.swap()?;
        }
        for (i, key) in b"nnelxas+-=rxcpc"
            .iter()
            .copied()
            .chain([b'm'; 20])
            .enumerate()
        {
            engine.key(key);
            engine.draw((181 + i) as f64 / 60., 3000, &data);
            assert_eq!(unsafe { gl::GetError() }, gl::NO_ERROR);
            display.swap()?;
        }
        engine.playback(false, None);
        engine.playback(true, None);
    }
    // A fast host loop alone doesn't prove the engine renders fresh frames.
    // Use the animated demo with no overlay that could change the pixels.
    let mut engine = Engine::new(&service, 320, 180, 1)?;
    let mut audio = Audio::new(None, true, None, 1.)?;
    let mut data = RenderData::default();
    let mut clock = FrameClock::new(240.);
    let mut previous = Vec::new();
    engine.playback(true, None);
    for frame in 1..=60 {
        let (time, samples) = clock.tick();
        assert!(audio.next(samples, &mut data)?);
        engine.draw(time, (time * 1000.) as u32, &data);
        let pixels = display.read_rgb(320, 180);
        assert!(pixels != previous, "repeated frame {frame} at 240 FPS");
        if frame == 60 {
            assert!(pixels.iter().any(|b| *b > 150));
            assert!(pixels.iter().any(|b| *b < 95));
        }
        previous = pixels;
        assert_eq!(unsafe { gl::GetError() }, gl::NO_ERROR);
        display.swap()?;
    }
    Ok(())
}
