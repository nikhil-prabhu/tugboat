//! The Logs tab: a container's output, followed live, with search.
//!
//! The stream runs only while this view exists. The detail page creates it
//! when the tab opens and drops it when the tab or the page closes, which
//! drops the tasks below and so stops the stream.

use std::ops::Range;
use std::time::Duration;

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::scroll::{ScrollableElement as _, ScrollbarAxis};
use gpui_kit::component::{ActiveTheme as _, Icon, Selectable as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tokio::sync::{mpsc, oneshot};
use tugboat_engine::{ContainerState, LogLine, LogStart, LogStream, RequestError};

use crate::containers::ContainersState;
use crate::log_buffer::{LOG_CAP, LogBuffer, keeps_following, thousands};
use crate::runtime::AbortOnDrop;
use crate::theme::{ConsoleColors, MONO_FONT, console_colors};

/// How many of the existing lines the tab starts with.
const INITIAL_LINES: usize = 1_000;
const ROW_HEIGHT: f32 = 20.;
/// How long to wait, after the stream ends, before checking whether the
/// container is running again: a restart may not have reached the list.
const RESUME_CHECK: Duration = Duration::from_millis(500);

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
    /// Dark, like the terminal's, in either app theme.
    colors: ConsoleColors,
    search: Entity<InputState>,
    stream: Stream,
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
            colors: console_colors(),
            search,
            stream: Stream::Ended,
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
        if self.following {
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
        let (_, line) = self.buffer.row(row)?;
        let colors = &self.colors;
        let highlight = HighlightStyle {
            background_color: Some(colors.highlight),
            ..Default::default()
        };
        let ranges: Vec<(Range<usize>, HighlightStyle)> = self
            .buffer
            .highlights(&line.text)
            .into_iter()
            .map(|range| (range, highlight))
            .collect();
        let time = line
            .time
            .as_ref()
            .map(|time| time.display())
            .unwrap_or_default();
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
                            .child(time),
                    )
                })
                .child(
                    div()
                        .flex_none()
                        .child(StyledText::new(line.text.clone()).with_highlights(ranges)),
                )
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
            .child(list)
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

impl Render for LogsView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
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
