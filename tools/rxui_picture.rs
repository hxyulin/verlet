//! Optional paired reference frames for desktop and web interaction tests.
pub fn capture<T: rxui::View>(
    ui: &mut rxui::TestUi<T, impl rxui::render::text::TextEngine>,
    name: &str,
    size: [u32; 2],
) {
    let Some(dir) = std::env::var_os("VERLET_PICTURES") else {
        return;
    };
    let original = ui.window().theme();
    let themes = verlet_ui::style::themes();
    let thread = std::thread::current();
    let test = thread.name().unwrap();
    for (look, theme) in [
        ("dark", themes.dark().clone()),
        ("light", themes.light().clone()),
    ] {
        if ui.window().theme() != theme {
            ui.window().set_theme(theme);
            ui.settle();
        }
        let pixels = ui.picture(1.).pixels;
        assert_eq!(pixels.len(), (size[0] * size[1] * 4) as usize);
        let path = std::path::Path::new(&dir).join(test);
        std::fs::create_dir_all(&path).unwrap();
        std::fs::write(
            path.join(format!("{name}-{look}-{}x{}.rgba", size[0], size[1])),
            pixels,
        )
        .unwrap();
    }
    if ui.window().theme() != original {
        ui.window().set_theme(original);
        ui.settle();
    }
}
