//! Tugboat: GPUI views, state and the terminal adapter.

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::v_flex;
use gpui_kit::*;

/// The root view of the main window.
///
/// In GPUI a *view* is any type that implements [`Render`]. It lives inside an
/// [`Entity`], a handle to state owned by the [`App`]. GPUI calls `render`
/// whenever the entity is marked dirty (with `cx.notify()`) and builds a fresh
/// tree of elements from it each frame; the view itself is long-lived.
struct TugboatWindow;

impl Render for TugboatWindow {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // `cx.theme()` reads the global theme that gpui-component and gpui-cn
        // share, so this view follows light and dark mode with the widgets.
        let theme = cx.theme();

        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .gap_2()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(div().text_xl().child("Tugboat"))
    }
}

fn main() {
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(|ctx| {
            // `gpui_kit::init` already runs `gpui_kit::component::init` when
            // the `component` feature is on, so it is not called again here.
            gpui_kit::init(ctx);
            gpui_cn::init(ctx); // last, so it owns the shared theme

            // GPUI keeps running after its last window closes; quit then.
            ctx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();

            let options = WindowOptions {
                window_bounds: Some(WindowBounds::centered(size(px(1100.), px(700.)), ctx)),
                titlebar: Some(TitlebarOptions {
                    title: Some("Tugboat".into()),
                    ..Default::default()
                }),
                // The Wayland app id, which compositors use to match the
                // window to its desktop entry and icon.
                app_id: Some("tugboat".into()),
                ..Default::default()
            };

            if let Err(error) =
                gpui_kit::open_window(options, ctx, |_window, cx| cx.new(|_| TugboatWindow))
            {
                eprintln!("tugboat: failed to open the main window: {error:#}");
                ctx.quit();
            }

            ctx.activate(true);
        });
}
