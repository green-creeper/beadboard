use beadboard::beads::watcher::ProcessRegistry;
use beadboard::config::{AppConfig, ThemeMode};
use beadboard::ui::app_shell::BeadboardApp;
use beadboard::ui::theme::apply_theme_mode;
use gpui_kit::{
    AppContext as _, Bounds, KeyBinding, Menu, MenuItem, TaskExt as _, TitlebarOptions,
    WindowBounds, WindowOptions, px, size,
};

gpui_kit::actions!(beadboard_app, [Quit]);

fn main() {
    tracing_subscriber::fmt::init();
    tracing::info!("Starting Beadboard");

    gpui_kit::application()
        .with_assets(gpui_kit::assets::AllAssets)
        .run(|cx| {
            gpui_kit::init(cx);

            cx.on_action(|_: &Quit, cx| cx.quit());
            cx.bind_keys([KeyBinding::new("cmd-q", Quit, None)]);
            cx.set_menus(vec![Menu {
                name: "Beadboard".into(),
                items: vec![MenuItem::action("Quit Beadboard", Quit)],
                disabled: false,
            }]);
            cx.activate(true);

            let theme_mode = AppConfig::load()
                .map(|cfg| cfg.theme_mode)
                .unwrap_or_default();
            apply_theme_mode(theme_mode, None, cx);

            cx.on_app_quit(|_| {
                ProcessRegistry::global().terminate_all();
                async {}
            })
            .detach();

            let bounds = Bounds::centered(None, size(px(1440.), px(900.)), cx);
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("Beadboard".into()),
                    ..Default::default()
                }),
                ..Default::default()
            };

            gpui_kit::open_window(options, cx, move |window, cx| {
                apply_theme_mode(theme_mode, Some(window), cx);
                let app = cx.new(|cx| BeadboardApp::new(window, cx));
                let app_for_appearance = app.clone();
                window
                    .observe_window_appearance(move |window, cx| {
                        let mode = app_for_appearance.read(cx).config.theme_mode;
                        if mode == ThemeMode::System {
                            apply_theme_mode(ThemeMode::System, Some(window), cx);
                            app_for_appearance.update(cx, |_, cx| cx.notify());
                        }
                    })
                    .detach();
                app
            })
            .detach_and_log_err(cx);
        });
}
