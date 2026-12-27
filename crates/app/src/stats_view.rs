//! The Stats tab: a container's CPU, memory, network and disk use, live,
//! with charts of the last five minutes.
//!
//! Like the Logs tab, the stream runs only while this view exists.

use std::time::{Duration, Instant};

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::chart::AreaChart;
use gpui_kit::component::{ActiveTheme as _, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tokio::sync::{mpsc, oneshot};
use tugboat_engine::{ContainerAction, ContainerState, RequestError, StatsSample};

use crate::action_bar;
use crate::container_actions::Target;
use crate::containers::ContainersState;
use crate::containers_page::notice;
use crate::runtime::AbortOnDrop;
use crate::stats_history::{HISTORY_POINTS, StatsHistory, StatsPoint, bytes};
use crate::theme::MONO_FONT;

/// As in the Logs tab: a restart may reach the list after the stream ends.
const RESUME_CHECK: Duration = Duration::from_millis(500);
const CHART_HEIGHT: f32 = 150.;

enum Stream {
    Reading,
    /// Not running; reading resumes when it runs again.
    Idle,
    Failed(String),
}

pub struct StatsView {
    containers: Entity<ContainersState>,
    id: String,
    history: StatsHistory,
    stream: Stream,
    _docker: Option<AbortOnDrop>,
    _reader: Option<Task<()>>,
    _resume: Option<Task<()>>,
    _containers: Subscription,
}

impl StatsView {
    pub fn new(containers: Entity<ContainersState>, id: String, cx: &mut Context<Self>) -> Self {
        let subscription = cx.observe(&containers, |this, _, cx| this.resume_if_running(cx));
        let mut view = Self {
            containers,
            id,
            history: StatsHistory::new(Instant::now()),
            stream: Stream::Idle,
            _docker: None,
            _reader: None,
            _resume: None,
            _containers: subscription,
        };
        view.resume_if_running(cx);
        view
    }

    fn state(&self, cx: &App) -> Option<ContainerState> {
        self.containers
            .read(cx)
            .container(&self.id)
            .map(|c| c.state)
    }

    fn resume_if_running(&mut self, cx: &mut Context<Self>) {
        // Docker sends a paused container's samples too: CPU at zero.
        let live = matches!(
            self.state(cx),
            Some(ContainerState::Running | ContainerState::Paused)
        );
        if live && matches!(self.stream, Stream::Idle) {
            self.start(cx);
        }
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        let client = self.containers.read(cx).client().clone();
        let id = self.id.clone();
        let (samples, mut received) = mpsc::channel::<StatsSample>(4);
        let (done, finished) = oneshot::channel::<Result<(), RequestError>>();
        self._docker = Some(AbortOnDrop::spawn(cx, async move {
            let _ = done.send(client.follow_stats(&id, samples).await);
        }));
        self._reader = Some(cx.spawn(async move |this, cx| {
            while let Some(sample) = received.recv().await {
                let pushed = this.update(cx, |this, cx| {
                    this.history.push(Instant::now(), sample);
                    cx.notify();
                });
                if pushed.is_err() {
                    return;
                }
            }
            let result = finished
                .await
                .unwrap_or_else(|_| Err(RequestError::Other("The stats stream stopped.".into())));
            let _ = this.update(cx, |this, cx| this.ended(result, cx));
        }));
        self.stream = Stream::Reading;
        cx.notify();
    }

    fn ended(&mut self, result: Result<(), RequestError>, cx: &mut Context<Self>) {
        self._docker = None;
        // The next samples follow a gap: no rate across it.
        self.history.pause();
        self.stream = match result {
            Ok(()) => Stream::Idle,
            Err(error) => Stream::Failed(error.to_string()),
        };
        if matches!(self.stream, Stream::Idle) {
            self._resume = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(RESUME_CHECK).await;
                let _ = this.update(cx, |this, cx| this.resume_if_running(cx));
            }));
        }
        cx.notify();
    }

    /// The figures across the top.
    fn render_cards(&self, point: &StatsPoint, cx: &App) -> impl IntoElement {
        let sample = &point.sample;
        let cpu = match sample.cpu_percent {
            Some(percent) => format!("{percent:.1}%"),
            None => "…".to_owned(),
        };
        let cores = if sample.cpus == 1 {
            "of 1 CPU".to_owned()
        } else {
            format!("of {} CPUs", sample.cpus)
        };
        let memory_detail = match sample.memory_percent() {
            Some(percent) => format!("of {} · {percent:.1}%", bytes(sample.memory_limit as f64)),
            None => String::new(),
        };
        let per_second = |value: f64| format!("{}/s", bytes(value));
        h_flex()
            .gap_3()
            .child(card("CPU", cpu, cores, cx))
            .child(card(
                "Memory",
                bytes(sample.memory_used as f64),
                memory_detail,
                cx,
            ))
            .child(card(
                "Network",
                format!("↓ {}", per_second(point.received)),
                format!("↑ {}", per_second(point.sent)),
                cx,
            ))
            .child(card(
                "Disk",
                format!("R {}", per_second(point.read)),
                format!("W {}", per_second(point.written)),
                cx,
            ))
            .child(card(
                "Processes",
                sample
                    .pids
                    .map(|p| p.to_string())
                    .unwrap_or_else(|| "–".into()),
                String::new(),
                cx,
            ))
    }

    fn render_charts(&self, cx: &App) -> impl IntoElement {
        let theme = cx.theme();
        let points: Vec<StatsPoint> = self.history.points().iter().copied().collect();
        let latest = points.last().map_or(0., |p| p.at);
        let ago = move |p: &StatsPoint| -> SharedString {
            match (latest - p.at).round() {
                0. => "now".into(),
                seconds => format!("{seconds:.0} s ago").into(),
            }
        };
        let x = |p: &StatsPoint| SharedString::from(format!("{:.0}", p.at));
        let fill = |color: Hsla| color.opacity(0.2);

        // CPU starts at a 100% scale, and grows past it for several cores.
        let cpu_max = points
            .iter()
            .filter_map(|p| p.sample.cpu_percent)
            .fold(100., f64::max);
        let cpu = AreaChart::new(points.clone())
            .id("cpu-chart")
            .appear(false)
            .x(x)
            .y(|p: &StatsPoint| p.sample.cpu_percent.unwrap_or_default())
            .stroke(theme.chart_1)
            .fill(fill(theme.chart_1))
            .linear()
            .x_axis(false)
            .point_count(HISTORY_POINTS)
            .y_domain(0., cpu_max)
            .y_axis(true)
            .y_tick_count(3)
            .y_tick_format(|v| format!("{v:.0}%"))
            .tooltip_title(ago)
            .tooltip_value(|_, _, v| format!("{v:.1}%").into());

        let memory_max = points
            .iter()
            .map(|p| p.sample.memory_used as f64)
            .fold(1., f64::max);
        let memory = AreaChart::new(points.clone())
            .id("memory-chart")
            .appear(false)
            .x(x)
            .y(|p: &StatsPoint| p.sample.memory_used as f64)
            .stroke(theme.chart_2)
            .fill(fill(theme.chart_2))
            .linear()
            .x_axis(false)
            .point_count(HISTORY_POINTS)
            .y_domain(0., memory_max * 1.25)
            .y_axis(true)
            .y_tick_count(3)
            .y_tick_format(bytes)
            .tooltip_title(ago)
            .tooltip_value(|_, _, v| bytes(v).into());

        let network_max = points
            .iter()
            .map(|p| p.received.max(p.sent))
            .fold(1024., f64::max);
        let network = AreaChart::new(points)
            .id("network-chart")
            .appear(false)
            .x(x)
            .y(|p: &StatsPoint| p.received)
            .name("Received")
            .stroke(theme.chart_3)
            .fill(fill(theme.chart_3))
            .y(|p: &StatsPoint| p.sent)
            .name("Sent")
            .stroke(theme.chart_4)
            .fill(fill(theme.chart_4))
            .linear()
            .x_axis(false)
            .point_count(HISTORY_POINTS)
            .y_domain(0., network_max * 1.25)
            .y_axis(true)
            .y_tick_count(3)
            .y_tick_format(|v| format!("{}/s", bytes(v)))
            .tooltip_title(ago)
            .tooltip_value(|_, _, v| format!("{}/s", bytes(v)).into());

        v_flex()
            .gap_3()
            .child(chart_card("CPU", cpu, cx))
            .child(chart_card("Memory", memory, cx))
            .child(chart_card("Network: received and sent", network, cx))
    }
}

/// One figure, with a line under it.
fn card(title: &'static str, value: String, detail: String, cx: &App) -> impl IntoElement {
    let theme = cx.theme();
    v_flex()
        .flex_1()
        .min_w_0()
        .gap_1()
        .p_4()
        .rounded(theme.radius_lg)
        .border_1()
        .border_color(theme.border)
        .child(
            div()
                .text_sm()
                .text_color(theme.muted_foreground)
                .child(title),
        )
        .child(
            div()
                .truncate()
                .text_xl()
                .font_family(MONO_FONT)
                .font_weight(FontWeight::SEMIBOLD)
                .child(value),
        )
        .child(
            div()
                .truncate()
                .text_sm()
                .font_family(MONO_FONT)
                .text_color(theme.muted_foreground)
                .child(detail),
        )
}

fn chart_card(title: &'static str, chart: impl IntoElement, cx: &App) -> impl IntoElement {
    let theme = cx.theme();
    v_flex()
        .gap_2()
        .p_4()
        .rounded(theme.radius_lg)
        .border_1()
        .border_color(theme.border)
        .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(title))
        .child(div().h(px(CHART_HEIGHT)).child(chart))
}

impl Render for StatsView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let state = self.state(cx);
        let latest = self.history.latest().copied();

        // Not running: say so, with a way to start it.
        let stopped = !matches!(
            state,
            Some(ContainerState::Running | ContainerState::Paused)
        );
        let start = self
            .containers
            .read(cx)
            .container(&self.id)
            .filter(|c| ContainerAction::Start.is_available(c.state))
            .map(Target::from)
            .map(|target| {
                let containers = self.containers.clone();
                Button::new("start-for-stats")
                    .small()
                    .primary()
                    .icon(IconName::Play)
                    .label("Start")
                    .on_click(move |_, window, cx| {
                        action_bar::request(
                            &containers,
                            ContainerAction::Start,
                            vec![target.clone()],
                            window,
                            cx,
                        );
                    })
            });

        let failure = match &self.stream {
            Stream::Failed(message) => Some(message.clone()),
            _ => None,
        };

        let Some(latest) = latest else {
            if let Some(message) = failure {
                return notice(
                    IconName::CircleAlert,
                    "Could not read the stats".into(),
                    Some(message.into()),
                    cx,
                );
            }
            if stopped {
                return v_flex()
                    .size_full()
                    .child(notice(
                        IconName::ChartLine,
                        "The container is not running".into(),
                        Some("Its stats show while it runs.".into()),
                        cx,
                    ))
                    .when_some(start, |view, start| {
                        view.child(h_flex().justify_center().pb_8().child(start))
                    })
                    .into_any_element();
            }
            return notice(
                IconName::ChartLine,
                "Waiting for the first sample…".into(),
                None,
                cx,
            );
        };

        let banner = match (failure, stopped) {
            (Some(message), _) => Some(format!("Could not read the stats. {message}")),
            (None, true) => {
                Some("The container is not running: these are its last figures.".into())
            }
            _ => None,
        };
        div()
            .id("stats")
            .size_full()
            .overflow_y_scroll()
            .child(
                v_flex()
                    .gap_4()
                    .pb_4()
                    .when_some(banner, |view, banner| {
                        view.child(
                            h_flex()
                                .gap_3()
                                .px_3()
                                .py_2()
                                .rounded(theme.radius)
                                .bg(theme.secondary)
                                .text_sm()
                                .child(div().flex_1().child(banner))
                                .when_some(start, |bar, start| bar.child(start)),
                        )
                    })
                    .child(self.render_cards(&latest, cx))
                    .child(self.render_charts(cx)),
            )
            .into_any_element()
    }
}
