fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    pkg_config::probe_library("pangocairo").expect("install Pango and Cairo development files");
    let sdl = pkg_config::Config::new()
        .atleast_version("3.2")
        .probe("sdl3")
        .expect("install SDL3 development files");
    let mut bindings = bindgen::Builder::default()
        .header_contents("sdl.h", "#include <SDL3/SDL.h>
           enum { VIZ_OPENGL = SDL_WINDOW_OPENGL, VIZ_RESIZABLE = SDL_WINDOW_RESIZABLE,
           VIZ_FULLSCREEN = SDL_WINDOW_FULLSCREEN, VIZ_HIDDEN = SDL_WINDOW_HIDDEN,
           VIZ_MINIMIZED = SDL_WINDOW_MINIMIZED, VIZ_HIDPI = SDL_WINDOW_HIGH_PIXEL_DENSITY };")
        .allowlist_var("VIZ_.*")
        .allowlist_function("SDL_(GetDisplayForWindow|GetCurrentDisplayMode)")
        .allowlist_function("SDL_(SetHint|Init|Quit|GetError|CreateWindow|DestroyWindow|GetWindowSizeInPixels|GetWindowFlags|SetWindowFullscreen|SetWindowTitle|PollEvent|PushEvent|HideCursor|ShowCursor|DisableScreenSaver|GL_.*)")
        .allowlist_var("SDL_(INIT_VIDEO|WINDOW_.*|HINT_.*|EVENT_.*|GL_.*)")
        .allowlist_var("SDLK_.*")
        .prepend_enum_name(false)
        .generate_comments(false)
        .layout_tests(false);
    for path in sdl.include_paths {
        bindings = bindings.clang_arg(format!("-I{}", path.display()));
    }
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    bindings
        .generate()
        .unwrap()
        .write_to_file(out.join("sdl.rs"))
        .unwrap();
}
