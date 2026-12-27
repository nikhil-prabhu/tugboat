//! Tugboat: GPUI views, state and the terminal adapter.

mod container_table;
mod containers;
mod containers_page;
mod runtime;
mod window;

use gpui_kit::*;

use crate::runtime::Tokio;
use crate::window::TugboatWindow;

fn main() {
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(|ctx| {
            // `gpui_kit::init` already runs `gpui_kit::component::init` when
            // the `component` feature is on, so it is not called again here.
            gpui_kit::init(ctx);
            gpui_cn::init(ctx); // last, so it owns the shared theme

            if let Err(error) = Tokio::init(ctx) {
                eprintln!("tugboat: failed to start the async runtime: {error}");
                ctx.quit();
                return;
            }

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

            if let Err(error) = gpui_kit::open_window(options, ctx, |window, cx| {
                cx.new(|cx| TugboatWindow::new(window, cx))
            }) {
                eprintln!("tugboat: failed to open the main window: {error:#}");
                ctx.quit();
            }

            ctx.activate(true);
        });
}
