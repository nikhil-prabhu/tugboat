//! Tugboat: GPUI views, state and the terminal adapter.

mod container_actions;
mod container_table;
mod containers;
mod containers_page;
mod decorations;
mod runtime;
mod theme;
mod window;

use gpui_kit::*;

use crate::decorations::TitleBarStyle;
use crate::runtime::Tokio;
use crate::theme::AppAssets;
use crate::window::TugboatWindow;

fn main() {
    gpui_kit::application()
        // Tugboat's icons, then gpui-component's default ones.
        .with_assets(AppAssets)
        .run(|ctx| {
            // Both gpui-cn and gpui-component add a root plugin to every
            // window, and plugins wrap the window in the order they register:
            // the last is outermost. gpui-cn's wraps everything in a painted
            // background, so it must sit inside gpui-component's, whose
            // client-side frame leaves a transparent margin for its shadow.
            // Hence gpui-cn first: it needs only gpui-base to exist.
            gpui_kit::base::init(ctx);
            gpui_cn::init(ctx);
            // `gpui_kit::init` runs `gpui_kit::component::init`, which runs
            // `gpui_base::init` again (harmless: it re-adds the same key
            // bindings). As the later of the two, gpui-component owns the
            // shared base theme.
            gpui_kit::init(ctx);
            theme::init(ctx); // Inter and JetBrains Mono, after the theme exists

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

            let options = TitleBarStyle::from_env().apply(WindowOptions {
                window_bounds: Some(WindowBounds::centered(size(px(1200.), px(760.)), ctx)),
                window_min_size: Some(size(px(1040.), px(560.))),
                // The Wayland app id, which compositors use to match the
                // window to its desktop entry and icon.
                app_id: Some("tugboat".into()),
                ..Default::default()
            });

            if let Err(error) = gpui_kit::open_window(options, ctx, |window, cx| {
                cx.new(|cx| TugboatWindow::new(window, cx))
            }) {
                eprintln!("tugboat: failed to open the main window: {error:#}");
                ctx.quit();
            }

            ctx.activate(true);
        });
}
