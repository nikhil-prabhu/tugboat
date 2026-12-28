//! The Logs tab: a container's output, followed live, with search, and
//! text that can be selected and copied.
//!
//! The stream runs only while this view exists. The detail page creates it
//! when the tab opens and drops it when the tab or the page closes, which
//! drops the tasks below and so stops the stream.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::notification::Notification;
use gpui_kit::component::scroll::{ScrollableElement as _, ScrollbarAxis};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Selectable as _, Sizable as _, WindowExt as _,
    h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tokio::sync::{mpsc, oneshot};
use tugboat_engine::{ContainerState, LogLine, LogStart, LogStream, RequestError};

use crate::containers::ContainersState;
use crate::log_buffer::{LOG_CAP, LogBuffer, Seq, keeps_following, thousands};
use crate::log_selection::{LogPoint, LogSelection, Mark, Unit, all_text, marks, selected_text};
use crate::runtime::AbortOnDrop;
use crate::terminal_look::{ConsoleColors, TerminalLook};
use crate::theme::MONO_FONT;

/// How many of the existing lines the tab starts with.
const INITIAL_LINES: usize = 1_000;
const ROW_HEIGHT: f32 = 20.;
/// How long to wait, after the stream ends, before checking whether the
/// container is running again: a restart may not have reached the list.
const RESUME_CHECK: Duration = Duration::from_millis(500);
/// How often a drag past the top or bottom edge scrolls the lines.
const AUTO_SCROLL_TICK: Duration = Duration::from_millis(16);

/// The key context of the lines, for their key bindings.
const KEY_CONTEXT: &str = "LogLines";

actions!(
    logs,
    [
        /// Copy the selected text.
        CopySelection,
        /// Select every line shown.
        SelectAllLines,
        /// Clear the selection.
        ClearSelection
    ]
);

/// Ctrl+C, Ctrl+A and Escape while the lines have focus.
pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("ctrl-c", CopySelection, Some(KEY_CONTEXT)),
        KeyBinding::new("ctrl-a", SelectAllLines, Some(KEY_CONTEXT)),
        KeyBinding::new("escape", ClearSelection, Some(KEY_CONTEXT)),
    ]);
}

/// Where the stream from Docker stands.
enum Stream {
    Reading,
    /// The container stopped; reading resumes when it runs again.
    Ended,
    Failed(String),
}

pub struct LogsView {
    containers: Entity<ContainersState>,
    id: String,
    buffer: LogBuffer,
    scroll: UniformListScrollHandle,
    /// Scrolling to each new line. Scrolling up stops it.
    following: bool,
    /// Lines arrived since the last draw and were not scrolled to yet.
    just_appended: bool,
    timestamps: bool,
    /// The terminal theme's, in either app theme.
    colors: ConsoleColors,
    search: Entity<InputState>,
    stream: Stream,
    /// Gets Ctrl+C and the other keys once the lines are clicked.
    focus: FocusHandle,
    selection: Option<LogSelection>,
    /// Set while the left button, pressed on the lines, is held. New lines
    /// are not scrolled to meanwhile, so the text stays under the pointer.
    dragging: bool,
    /// Where the pointer was last seen during a drag.
    drag_position: Option<Point<Pixels>>,
    _auto_scroll: Option<Task<()>>,
    /// Where each line on screen was drawn, by number, filled in as the
    /// rows paint, to find the line and character under the pointer.
    row_bounds: Rc<RefCell<HashMap<Seq, Bounds<Pixels>>>>,
    /// Reads Docker's stream, on the Tokio runtime.
    _docker: Option<AbortOnDrop>,
    /// Hands its batches to this view, on GPUI's executor.
    _reader: Option<Task<()>>,
    _resume: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl LogsView {
    pub fn new(
        containers: Entity<ContainersState>,
        id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search the logs"));
        let subscriptions = vec![
            // The terminal theme colours the logs too.
            cx.observe_global::<TerminalLook>(|this, cx| {
                this.colors = cx.global::<TerminalLook>().console;
                cx.notify();
            }),
            cx.subscribe(&search, |this, search, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    let query = search.read(cx).value().to_string();
                    this.search_changed(&query, cx);
                }
            }),
            cx.observe(&containers, |this, _, cx| this.resume_if_running(cx)),
        ];
        let mut view = Self {
            containers,
            id,
            buffer: LogBuffer::new(LOG_CAP),
            scroll: UniformListScrollHandle::new(),
            following: true,
            just_appended: false,
            timestamps: false,
            colors: cx.global::<TerminalLook>().console,
            search,
            stream: Stream::Ended,
            focus: cx.focus_handle(),
            selection: None,
            dragging: false,
            drag_position: None,
            _auto_scroll: None,
            row_bounds: Rc::default(),
            _docker: None,
            _reader: None,
            _resume: None,
            _subscriptions: subscriptions,
        };
        view.start(cx);
        view
    }

    /// Read from Docker: the last lines at first, then after a restart only
    /// what came after the newest line already shown.
    fn start(&mut self, cx: &mut Context<Self>) {
        let start = match self.buffer.last_time() {
            Some(time) => LogStart::After(time),
            None => LogStart::Tail(INITIAL_LINES),
        };
        let client = self.containers.read(cx).client().clone();
        let id = self.id.clone();
        // Bounded: while this view is behind, Docker's stream waits.
        let (batches, mut received) = mpsc::channel::<Vec<LogLine>>(4);
        let (done, finished) = oneshot::channel::<Result<(), RequestError>>();
        self._docker = Some(AbortOnDrop::spawn(cx, async move {
            let _ = done.send(client.follow_logs(&id, start, batches).await);
        }));
        self._reader = Some(cx.spawn(async move |this, cx| {
            while let Some(batch) = received.recv().await {
                if this.update(cx, |this, cx| this.append(batch, cx)).is_err() {
                    return;
                }
            }
            // The sender is gone, so the request has its answer.
            let result = finished
                .await
                .unwrap_or_else(|_| Err(RequestError::Other("The log stream stopped.".into())));
            let _ = this.update(cx, |this, cx| this.ended(result, cx));
        }));
        self.stream = Stream::Reading;
        cx.notify();
    }

    fn append(&mut self, batch: Vec<LogLine>, cx: &mut Context<Self>) {
        self.buffer.push(batch);
        // Dropped lines leave the selection.
        let first = self.buffer.first_seq();
        self.selection = self.selection.take().and_then(|s| s.trimmed(first));
        if self.following && !self.dragging {
            self.scroll.scroll_to_bottom();
            self.just_appended = true;
        }
        cx.notify();
    }

    fn ended(&mut self, result: Result<(), RequestError>, cx: &mut Context<Self>) {
        self._docker = None;
        self.stream = match result {
            Ok(()) => Stream::Ended,
            Err(error) => Stream::Failed(error.to_string()),
        };
        if matches!(self.stream, Stream::Ended) {
            // A quick restart may reach the list before the stream ended,
            // so no later change of the list would resume it.
            self._resume = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(RESUME_CHECK).await;
                let _ = this.update(cx, |this, cx| this.resume_if_running(cx));
            }));
        }
        cx.notify();
    }

    fn resume_if_running(&mut self, cx: &mut Context<Self>) {
        let running = self
            .containers
            .read(cx)
            .container(&self.id)
            .is_some_and(|c| c.state == ContainerState::Running);
        if running && matches!(self.stream, Stream::Ended) {
            self.start(cx);
        }
    }

    fn search_changed(&mut self, query: &str, cx: &mut Context<Self>) {
        // Keep the line at the top in view, unless following.
        let top = self.buffer.row(self.top_row()).map(|(seq, _)| seq);
        self.buffer.set_query(query);
        match top {
            _ if self.following => self.scroll.scroll_to_bottom(),
            Some(seq) => self
                .scroll
                .scroll_to_item(self.buffer.row_at_or_after(seq), ScrollStrategy::Top),
            None => {}
        }
        self.just_appended = true;
        cx.notify();
    }

    /// The row at the top of the view. Every row has the same height.
    fn top_row(&self) -> usize {
        let offset = self.scroll.0.borrow().base_handle.offset();
        (-offset.y / px(ROW_HEIGHT)).max(0.) as usize
    }

    fn jump_to_latest(&mut self, cx: &mut Context<Self>) {
        self.following = true;
        self.just_appended = true;
        self.scroll.scroll_to_bottom();
        cx.notify();
    }

    /// The line and character under `position`, in window coordinates.
    /// Above or below the lines on screen, the start of the top one or the
    /// end of the bottom one, so a drag past an edge selects up to it.
    fn point_at(&self, position: Point<Pixels>, window: &mut Window) -> Option<LogPoint> {
        let rows = self.row_bounds.borrow();
        let viewport = self.scroll.0.borrow().base_handle.bounds();
        let distance = |bounds: &Bounds<Pixels>| {
            if position.y < bounds.top() {
                (bounds.top() - position.y) / px(1.)
            } else if position.y >= bounds.bottom() {
                (position.y - bounds.bottom()) / px(1.) + 0.5
            } else {
                0.
            }
        };
        let (seq, bounds) = rows
            .iter()
            .min_by(|(_, a), (_, b)| distance(a).total_cmp(&distance(b)))
            .map(|(seq, bounds)| (*seq, *bounds))?;
        let text = &self.buffer.line(seq)?.text;
        let offset = if position.y < viewport.top() {
            0
        } else if position.y >= viewport.bottom() {
            text.len()
        } else if text.is_empty() {
            0
        } else {
            // The lines are drawn in one font and size, so shaping the line
            // again finds the character the pointer is over.
            let run = TextRun {
                len: text.len(),
                font: font(MONO_FONT),
                color: self.colors.foreground,
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let font_size = window.rem_size() * 0.875; // `text_sm`
            let shaped =
                window
                    .text_system()
                    .shape_line(text.clone().into(), font_size, &[run], None);
            shaped.closest_index_for_x(position.x - bounds.left())
        };
        Some(LogPoint::new(seq, offset))
    }

    fn press(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        let Some(point) = self.point_at(event.position, window) else {
            return;
        };
        let buffer = &self.buffer;
        let text = |seq| buffer.line(seq).map(|line| line.text.as_str());
        match &mut self.selection {
            // Shift-click moves the free end of the selection there.
            Some(selection) if event.modifiers.shift => selection.extend_to(point, text),
            _ => {
                let unit = Unit::from_clicks(event.click_count);
                self.selection = Some(LogSelection::begin(point, unit, text));
            }
        }
        self.dragging = true;
        self.drag_position = Some(event.position);
        cx.notify();
    }

    fn drag(&mut self, position: Point<Pixels>, window: &mut Window, cx: &mut Context<Self>) {
        if !self.dragging {
            return;
        }
        self.drag_position = Some(position);
        self.extend_selection(position, window);
        let viewport = self.scroll.0.borrow().base_handle.bounds();
        let outside = position.y < viewport.top() || position.y >= viewport.bottom();
        if outside && self._auto_scroll.is_none() {
            self.start_auto_scroll(cx);
        }
        cx.notify();
    }

    fn extend_selection(&mut self, position: Point<Pixels>, window: &mut Window) {
        let Some(point) = self.point_at(position, window) else {
            return;
        };
        let buffer = &self.buffer;
        if let Some(selection) = &mut self.selection {
            selection.extend_to(point, |seq| buffer.line(seq).map(|line| line.text.as_str()));
        }
    }

    fn release(&mut self, cx: &mut Context<Self>) {
        if !self.dragging {
            return;
        }
        self.dragging = false;
        self.drag_position = None;
        self._auto_scroll = None;
        // A click without a drag only clears.
        if self.selection.as_ref().is_some_and(LogSelection::is_empty) {
            self.selection = None;
        }
        cx.notify();
    }

    /// While the pointer is past the top or bottom edge during a drag,
    /// scroll that way, faster the further it is, and select as it goes.
    fn start_auto_scroll(&mut self, cx: &mut Context<Self>) {
        self._auto_scroll = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(AUTO_SCROLL_TICK).await;
                let going = this.update(cx, |this, cx| this.auto_scroll_step(cx));
                if !matches!(going, Ok(true)) {
                    break;
                }
            }
        }));
    }

    /// One step of auto-scroll; `false` once it should stop.
    fn auto_scroll_step(&mut self, cx: &mut Context<Self>) -> bool {
        let (Some(position), true) = (self.drag_position, self.dragging) else {
            self._auto_scroll = None;
            return false;
        };
        let handle = self.scroll.0.borrow().base_handle.clone();
        let viewport = handle.bounds();
        let past = if position.y < viewport.top() {
            position.y - viewport.top()
        } else if position.y >= viewport.bottom() {
            position.y - viewport.bottom()
        } else {
            self._auto_scroll = None;
            return false;
        };
        // From a row a second up to about forty, by how far past it is.
        let step = (past / px(1.)).clamp(-40., 40.) / 2.;
        let content = self.buffer.rows() as f32 * ROW_HEIGHT + 8.; // `py_1`
        let lowest = -(content - viewport.size.height / px(1.)).max(0.);
        let mut offset = handle.offset();
        offset.y = px((offset.y / px(1.) - step).clamp(lowest, 0.));
        handle.set_offset(offset);
        // The rows move on the next frame; select to the edge row then.
        cx.notify();
        true
    }

    fn copy_selection(&mut self, _: &CopySelection, _: &mut Window, cx: &mut Context<Self>) {
        let Some(selection) = self.selection.as_ref().filter(|s| !s.is_empty()) else {
            return;
        };
        let text = selected_text(&self.buffer, selection, self.timestamps);
        cx.write_to_clipboard(ClipboardItem::new_string(text));
    }

    fn select_all(&mut self, _: &SelectAllLines, _: &mut Window, cx: &mut Context<Self>) {
        let rows = self.buffer.rows();
        let (Some((first, _)), Some((last, line))) =
            (self.buffer.row(0), self.buffer.row(rows.saturating_sub(1)))
        else {
            return;
        };
        self.selection = Some(LogSelection::lines((first, 0), (last, line.text.len())));
        cx.notify();
    }

    /// Escape clears the selection; with none, it goes on to the window,
    /// which goes back to the list.
    fn clear_selection(&mut self, _: &ClearSelection, _: &mut Window, cx: &mut Context<Self>) {
        if self.selection.take().is_some() {
            cx.notify();
        } else {
            cx.propagate();
        }
    }

    pub fn focus_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search
            .update(cx, |search, cx| search.focus(window, cx));
    }

    /// Copy every row shown, and say how many.
    fn copy_all(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rows = self.buffer.rows();
        if rows == 0 {
            return;
        }
        cx.write_to_clipboard(ClipboardItem::new_string(all_text(
            &self.buffer,
            self.timestamps,
        )));
        let message = match rows {
            1 => "Copied 1 line.".to_owned(),
            n => format!("Copied {} lines.", thousands(n)),
        };
        window.push_notification(Notification::success(message), cx);
    }

    fn render_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let total = self.buffer.total();
        let count = if self.buffer.query().is_empty() {
            format!("{} lines", thousands(total))
        } else {
            format!(
                "{} of {} lines",
                thousands(self.buffer.rows()),
                thousands(total)
            )
        };
        let status = match self.stream {
            Stream::Reading => "Following",
            Stream::Ended => "Stopped; resumes when the container runs",
            Stream::Failed(_) => "Stopped",
        };
        h_flex()
            .gap_4()
            .child(
                div().w(px(320.)).child(
                    Input::new(&self.search)
                        .small()
                        .prefix(Icon::new(IconName::Search).text_color(muted))
                        .cleanable(true),
                ),
            )
            .child(div().text_sm().text_color(muted).child(count))
            .when(total == LOG_CAP, |bar| {
                bar.child(
                    div()
                        .text_sm()
                        .text_color(muted)
                        .child(format!("(the newest {})", thousands(LOG_CAP))),
                )
            })
            .child(div().flex_1())
            .child(div().text_sm().text_color(muted).child(status))
            .child(
                Button::new("copy-logs")
                    .small()
                    .outline()
                    .icon(IconName::Copy)
                    .label("Copy")
                    .tooltip(if self.buffer.query().is_empty() {
                        "Copy every line shown, up to the newest 10,000"
                    } else {
                        "Copy the matching lines"
                    })
                    .disabled(self.buffer.rows() == 0)
                    .on_click(cx.listener(|this, _, window, cx| this.copy_all(window, cx))),
            )
            .child(
                Button::new("timestamps")
                    .small()
                    .outline()
                    .label("Timestamps")
                    .selected(self.timestamps)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.timestamps = !this.timestamps;
                        cx.notify();
                    })),
            )
    }

    fn render_row(&self, row: usize) -> Option<AnyElement> {
        let (seq, line) = self.buffer.row(row)?;
        let colors = &self.colors;
        let selected = self
            .selection
            .as_ref()
            .and_then(|selection| selection.span_on(seq, line.text.len()));
        let continues = self
            .selection
            .as_ref()
            .is_some_and(|selection| selection.continues_after(seq));
        let style = |mark| match mark {
            Mark::Match => HighlightStyle {
                background_color: Some(colors.highlight),
                ..Default::default()
            },
            Mark::Selected => HighlightStyle {
                background_color: Some(colors.selection),
                color: Some(colors.selection_text),
                ..Default::default()
            },
        };
        let ranges: Vec<(Range<usize>, HighlightStyle)> =
            marks(&self.buffer.highlights(&line.text), selected.clone())
                .into_iter()
                .map(|(range, mark)| (range, style(mark)))
                .collect();
        // The time copies with a line copied from its start, so it is
        // marked with it.
        let time_selected = selected.as_ref().is_some_and(|span| span.start == 0)
            && (continues || selected.as_ref().is_some_and(|span| !span.is_empty()));
        let time = line
            .time
            .as_ref()
            .map(|time| time.display())
            .unwrap_or_default();
        // Each row reports where its text was drawn, to map the pointer to
        // a character.
        let row_bounds = self.row_bounds.clone();
        let report = canvas(
            move |bounds, _, _| {
                row_bounds.borrow_mut().insert(seq, bounds);
            },
            |_, _, _, _| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .size_full();
        Some(
            h_flex()
                .id(row)
                .h(px(ROW_HEIGHT))
                .pr_4()
                .whitespace_nowrap()
                .child(
                    // stderr gets a red mark at the edge.
                    div()
                        .flex_none()
                        .w(px(3.))
                        .h_full()
                        .mr_3()
                        .when(line.stream == LogStream::Stderr, |mark| {
                            mark.bg(colors.error)
                        }),
                )
                .when(self.timestamps, |row| {
                    row.child(
                        div()
                            .flex_none()
                            .mr_3()
                            .text_color(colors.muted)
                            .when(time_selected, |time| {
                                time.bg(colors.selection).text_color(colors.selection_text)
                            })
                            .child(time),
                    )
                })
                .child(
                    div()
                        .relative()
                        .flex_none()
                        .child(StyledText::new(line.text.clone()).with_highlights(ranges))
                        .child(report),
                )
                // A selected line break, so selected empty lines show too.
                .when(continues, |row| {
                    row.child(div().flex_none().w(px(7.)).h(px(16.)).bg(colors.selection))
                })
                .into_any_element(),
        )
    }

    fn render_lines(&self, cx: &mut Context<Self>) -> AnyElement {
        let colors = &self.colors;
        if self.buffer.rows() == 0 {
            let (title, detail) = match (&self.stream, self.buffer.query().is_empty()) {
                (_, false) => ("No lines match", None),
                (Stream::Reading, true) => ("No output yet", Some("New lines appear here.")),
                _ => ("No logs", None),
            };
            // On the console's dark background, like the lines would be.
            return v_flex()
                .size_full()
                .items_center()
                .justify_center()
                .gap_1()
                .child(
                    div()
                        .text_color(colors.foreground)
                        .font_weight(FontWeight::MEDIUM)
                        .child(title),
                )
                .when_some(detail, |view, detail| {
                    view.child(div().text_sm().text_color(colors.muted).child(detail))
                })
                .into_any_element();
        }
        // `uniform_list` draws only the rows in view; every row has the same
        // height. Unconstrained, its rows take the width of the widest one,
        // which it measures, and the list scrolls sideways.
        let list = uniform_list(
            "log-lines",
            self.buffer.rows(),
            cx.processor(|this, range: Range<usize>, _window, _cx| {
                // The rows drawn now report their places afresh.
                this.row_bounds.borrow_mut().clear();
                range
                    .filter_map(|row| this.render_row(row))
                    .collect::<Vec<_>>()
            }),
        )
        .with_horizontal_sizing_behavior(ListHorizontalSizingBehavior::Unconstrained)
        .with_width_from_item(self.buffer.widest_row())
        .track_scroll(&self.scroll)
        .size_full()
        .py_1();

        div()
            .id("log-view")
            .relative()
            .size_full()
            .font_family(MONO_FONT)
            .text_sm()
            .text_color(colors.foreground)
            // Scrolling changes whether the list follows, which `render`
            // works out; draw again to do it.
            .on_scroll(cx.listener(|_, _, _, cx| cx.notify()))
            .child(
                div()
                    .id("log-lines-area")
                    .size_full()
                    .key_context(KEY_CONTEXT)
                    .track_focus(&self.focus)
                    .cursor_text()
                    .on_action(cx.listener(Self::copy_selection))
                    .on_action(cx.listener(Self::select_all))
                    .on_action(cx.listener(Self::clear_selection))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, event: &MouseDownEvent, window, cx| {
                            this.press(event, window, cx);
                        }),
                    )
                    .child(list)
                    .when(self.dragging, |area| area.child(self.drag_listener(cx))),
            )
            .scrollbar(&self.scroll, ScrollbarAxis::Both)
            .when(!self.following, |view| {
                view.child(
                    div().absolute().bottom_4().right_6().child(
                        Button::new("jump-to-latest")
                            .small()
                            .primary()
                            .icon(IconName::ChevronDown)
                            .label("Jump to latest")
                            .on_click(cx.listener(|this, _, _, cx| this.jump_to_latest(cx))),
                    ),
                )
            })
            .into_any_element()
    }
}

impl LogsView {
    /// While dragging: follows the pointer anywhere in the window, which a
    /// listener on the lines would not, as it hears only the pointer over
    /// them.
    fn drag_listener(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let view = cx.entity().downgrade();
        canvas(
            |_, _, _| {},
            move |_, _, window, _| {
                let moving = view.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, window, cx| {
                    if phase != DispatchPhase::Capture {
                        return;
                    }
                    let _ = moving.update(cx, |this, cx| {
                        if event.pressed_button == Some(MouseButton::Left) {
                            this.drag(event.position, window, cx);
                        } else {
                            // The button was let go where no up event came.
                            this.release(cx);
                        }
                    });
                });
                let releasing = view.clone();
                window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                    if phase == DispatchPhase::Capture && event.button == MouseButton::Left {
                        let _ = releasing.update(cx, |this, cx| this.release(cx));
                    }
                });
            },
        )
        .absolute()
        .size_0()
    }
}

impl Render for LogsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // While auto-scrolling, the rows under the pointer moved since the
        // last frame: select to the edge row now on screen.
        if let (true, Some(position)) = (self._auto_scroll.is_some(), self.drag_position) {
            self.extend_selection(position, window);
        }
        self.following = keeps_following(
            self.following,
            self.just_appended,
            self.scroll.is_scrolled_to_end(),
        );
        self.just_appended = false;

        let (radius, danger, border) = {
            let theme = cx.theme();
            (theme.radius, theme.danger, theme.border)
        };
        let failure = match &self.stream {
            Stream::Failed(message) => Some(message.clone()),
            _ => None,
        };
        v_flex()
            .size_full()
            .gap_3()
            .child(self.render_toolbar(cx))
            .when_some(failure, |view, message| {
                view.child(
                    h_flex()
                        .gap_3()
                        .px_3()
                        .py_2()
                        .rounded(radius)
                        .bg(danger.opacity(0.1))
                        .text_sm()
                        .child(Icon::new(IconName::CircleAlert).text_color(danger))
                        .child(
                            div()
                                .flex_1()
                                .child(format!("Could not read the logs. {message}")),
                        )
                        .child(
                            Button::new("retry-logs")
                                .small()
                                .label("Try again")
                                .on_click(cx.listener(|this, _, _, cx| this.start(cx))),
                        ),
                )
            })
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .rounded(radius)
                    .border_1()
                    .border_color(border)
                    .bg(self.colors.background)
                    .overflow_hidden()
                    .child(self.render_lines(cx)),
            )
    }
}
