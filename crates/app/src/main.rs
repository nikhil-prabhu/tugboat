//! Tugboat: GPUI views, state and the terminal adapter.

mod action_bar;
mod column_sort;
mod compose_groups;
mod container_actions;
mod container_detail;
mod container_table;
mod container_usage;
mod containers;
mod containers_page;
mod create_forms;
mod create_network;
mod create_volume;
mod decorations;
mod exec_source;
mod image_actions;
mod image_table;
mod images_page;
mod list_keys;
mod log_buffer;
mod log_selection;
mod logs_view;
mod network_table;
mod networks_page;
mod notices;
mod page_parts;
mod resource_actions;
mod run_container;
mod runtime;
mod settings;
mod settings_page;
mod stats_history;
mod stats_view;
mod stop_notes;
mod terminal_look;
mod terminal_panel;
mod terminal_tabs;
mod theme;
mod volume_table;
mod volumes_page;
mod window;

use gpui_kit::*;

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use crate::decorations::TitleBarStyle;
use crate::exec_source::OpenShells;
use crate::runtime::Tokio;
use crate::settings::SettingsStore;
use crate::terminal_look::TerminalLook;
use crate::theme::AppAssets;
use crate::window::TugboatWindow;

fn main() {
    let runtime = match runtime::start() {
        Ok(runtime) => runtime,
        Err(error) => {
            eprintln!("tugboat: failed to start the async runtime: {error}");
            std::process::exit(1);
        }
    };
    let handle = runtime.handle().clone();
    let shells = OpenShells::default();
    let open_shells = shells.clone();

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
            // Copy, paste, scrollback and font zoom in a focused terminal.
            // Tab and Ctrl-C reach the shell without any binding.
            ctx.bind_keys(gpui_cn::terminal::default_key_bindings());
            // Copy and select-all in the Logs tab.
            logs_view::bind_keys(ctx);
            // Moving through lists, switching pages and tabs, and Escape.
            list_keys::bind_keys(ctx);
            window::bind_keys(ctx);
            container_detail::bind_keys(ctx);

            Tokio::init(ctx, handle);
            ctx.set_global(open_shells);

            // The settings file, then the terminals' look from it. The main
            // window sets light or dark when it opens, and works the look
            // out again for that mode.
            ctx.set_global(SettingsStore::load());
            let look = TerminalLook::load(ctx);
            ctx.set_global(look);

            // GPUI keeps running after its last window closes. Quit when the
            // main window closes, even with the terminal window still open.
            let main_window: Rc<Cell<Option<WindowId>>> = Rc::default();
            let closing = main_window.clone();
            ctx.on_window_closed(move |cx, closed| {
                if closing.get() == Some(closed) || cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();

            let title_bar = ctx.global::<SettingsStore>().settings.appearance.title_bar;
            let options = TitleBarStyle::choose(title_bar).apply(WindowOptions {
                window_bounds: Some(WindowBounds::centered(size(px(1200.), px(760.)), ctx)),
                window_min_size: Some(size(px(1080.), px(560.))),
                // The Wayland app id, which compositors use to match the
                // window to its desktop entry and icon.
                app_id: Some("tugboat".into()),
                ..Default::default()
            });

            match gpui_kit::open_window(options, ctx, |window, cx| {
                cx.new(|cx| TugboatWindow::new(window, cx))
            }) {
                Ok((handle, _)) => main_window.set(Some(handle.window_id())),
                Err(error) => {
                    eprintln!("tugboat: failed to open the main window: {error:#}");
                    ctx.quit();
                }
            }

            ctx.activate(true);
        });

    // The event loop has ended. Docker keeps an exec running after its
    // client goes, so hang up the shells still open, and give that a few
    // seconds: GPUI's own quit handlers get only 200 ms.
    shells.hang_up_all(&runtime, Duration::from_secs(3));
}
