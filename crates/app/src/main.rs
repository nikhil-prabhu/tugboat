//! Tugboat: GPUI views, state and the terminal adapter.

mod fake_containers;

use gpui_cn::terminal::{LocalTerminalOptions, Terminal, TerminalConfig, TerminalState};
use gpui_kit::component::table::{DataTable, TableState};
use gpui_kit::component::{ActiveTheme as _, v_flex};
use gpui_kit::*;

use crate::fake_containers::FakeContainers;

/// The root view of the main window.
///
/// In GPUI a *view* is any type that implements [`Render`]. It lives inside an
/// [`Entity`], a handle to state owned by the [`App`]. GPUI calls `render`
/// whenever the entity is marked dirty (with `cx.notify()`) and builds a fresh
/// tree of elements from it each frame; the view itself is long-lived.
struct TugboatWindow {
    /// The table's state: scroll position, selection and column widths, plus
    /// the delegate that supplies the rows.
    table: Entity<TableState<FakeContainers>>,
    /// The terminal's state: the latest frame from the shell, its status and
    /// its focus. The shell itself runs in a pty on another thread.
    terminal: Entity<TerminalState>,
}

impl TugboatWindow {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        // Child entities are created with `cx.new`. Each owns its own state
        // and can notify on its own; the window holds handles to them.
        let table = cx.new(|cx| TableState::new(FakeContainers::new(500), window, cx));

        // The user's login shell in a local pty, picked as Ghostty picks it.
        let terminal = cx.new(|cx| {
            TerminalState::local(
                LocalTerminalOptions::default(),
                TerminalConfig::default(),
                window,
                cx,
            )
        });

        // Re-render this view whenever the terminal notifies, for example
        // when a new frame arrives or the shell exits. `detach` keeps the
        // subscription alive for as long as both entities live.
        cx.observe(&terminal, |_, _, cx| cx.notify()).detach();

        // Start with the keyboard in the terminal, so typing works at once.
        // `FocusHandle` is a cheap, cloneable handle; clone it so the read
        // borrow of `cx` ends before `focus` borrows it mutably.
        let focus = terminal.read(cx).focus_handle().clone();
        focus.focus(window, cx);

        Self { table, terminal }
    }
}

impl Render for TugboatWindow {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // `cx.theme()` reads the global theme that gpui-component and gpui-cn
        // share, so this view follows light and dark mode with the widgets.
        let theme = cx.theme();

        // Two halves of equal height. `flex_1` lets each grow into the free
        // space, and `min_h_0` lets them shrink below their content's height,
        // so the terminal sees a new grid size whenever the window resizes.
        v_flex()
            .size_full()
            .bg(theme.background)
            .text_color(theme.foreground)
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .child(DataTable::new(&self.table).stripe(true)),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .border_t_1()
                    .border_color(theme.border)
                    .child(Terminal::new("shell", &self.terminal)),
            )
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

            // Copy, paste, scrollback and font zoom for focused terminals.
            // Tab and Ctrl-C reach the shell without any binding.
            ctx.bind_keys(gpui_cn::terminal::default_key_bindings());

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
