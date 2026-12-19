mod agent;
mod audio;
mod chat;
mod credentials;
mod flux;
mod mac;
mod markdown;
mod panel;
mod preferences;

use std::borrow::Cow;

use gpui::{
    AppContext, Application, Bounds, KeyBinding, Menu, MenuItem, WindowBackgroundAppearance,
    WindowBounds, WindowKind, WindowOptions, actions, point, px, size,
};

use panel::{Dismiss, Panel};
use preferences::{DEFAULT_HEIGHT, DEFAULT_WIDTH, MIN_HEIGHT, MIN_WIDTH, Preferences};

const GEIST_MONO: &str = "Geist Mono";
const GEIST_MONO_REGULAR: &[u8] = include_bytes!("../assets/fonts/GeistMono-Regular.ttf");

actions!(interview_assist, [Quit]);

fn main() {
    // Both AWS-LC and ring are enabled by our dependencies. Rig's WSS
    // connector needs a default Rustls provider before it can connect.
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();

    Application::new().run(|cx| {
        cx.text_system()
            .add_fonts(vec![
                Cow::Borrowed(GEIST_MONO_REGULAR),
                Cow::Borrowed(include_bytes!("../assets/fonts/GeistMono-SemiBold.ttf")),
                Cow::Borrowed(include_bytes!("../assets/fonts/GeistMono-Bold.ttf")),
            ])
            .expect("failed to load bundled Geist Mono fonts");

        cx.bind_keys([
            KeyBinding::new("cmd-q", Quit, None),
            KeyBinding::new("escape", Dismiss, None),
        ]);
        cx.on_action(|_: &Quit, cx| cx.quit());
        cx.set_menus(vec![Menu {
            name: "Interview Assist".into(),
            items: vec![MenuItem::action("Quit Interview Assist", Quit)],
        }]);
        cx.on_window_closed(|cx| cx.quit()).detach();

        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                    point(px(0.), px(0.)),
                    size(px(DEFAULT_WIDTH as f32), px(DEFAULT_HEIGHT as f32)),
                ))),
                titlebar: None,
                focus: false,
                show: false,
                kind: WindowKind::PopUp,
                is_minimizable: false,
                window_min_size: Some(size(px(MIN_WIDTH as f32), px(MIN_HEIGHT as f32))),
                window_background: WindowBackgroundAppearance::Transparent,
                ..Default::default()
            },
            |window, cx| cx.new(|cx| Panel::new(Preferences::load(), window, cx)),
        )
        .expect("failed to open the Interview Assist panel");
    });
}
