//! Integration coverage for a user-supplied runtime. Never download it
//! during builds, packaging, or tests.
use crate::{
    apple::{Engine, RenderData},
    assets,
    audio::Audio,
    display::Display,
    mpris::Track,
    overlay::Overlay,
};
use anyhow::Result;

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
    let mut baseline = None;
    // The second pass exercises the overlay before drawing the same scene.
    // The final frame is uncovered and should match the first pass.
    for with_overlay in [false, true] {
        let mut engine = Engine::new(&service, 320, 180, 1)?;
        let mut overlay = Overlay::new(false, false, false, false)?;
        let mut audio = Audio::new(None, true, None, 1.)?;
        let mut data = RenderData::default();
        for f in 0..180 {
            let time = (f + 1) as f64 / 60.;
            let track = if f < 100 { &first } else { &second };
            engine.playback(!(60..75).contains(&f), Some(track));
            if f == 35 {
                engine.reshape(240, 136);
            }
            if f == 55 {
                engine.reshape(320, 180);
            }
            assert!(audio.next(f, 60, &mut data)?);
            engine.draw(time, (time * 1000.) as u32, &data);
            if with_overlay && f < 179 {
                overlay.update(Some(track), time, None)?;
                if f == 20 || f == 90 {
                    overlay.toggle_help();
                }
                overlay.draw(320, 180, time)?;
            }
            if f == 179 {
                let pixels = display.read_rgb(320, 180);
                assert!(pixels.iter().any(|b| *b > 150));
                assert!(pixels.iter().any(|b| *b < 95));
                if let Some(old) = &baseline {
                    assert!(
                        old == &pixels,
                        "drawing the overlay changed the underlying visualizer"
                    );
                }
                baseline = Some(pixels);
            }
            assert_eq!(unsafe { gl::GetError() }, gl::NO_ERROR);
            display.swap()?;
        }
        if with_overlay {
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
    }
    Ok(())
}
