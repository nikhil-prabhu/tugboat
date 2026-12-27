//! Pieces the list pages and the details views share: a page's heading,
//! sortable column titles, and sections of keys and values.

use std::time::SystemTime;

use gpui_kit::assets::IconName;
use gpui_kit::base::SelectableText;
use gpui_kit::component::{ActiveTheme as _, Icon, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tugboat_engine::Container;

use crate::container_table::{age_text, status_dot};
use crate::containers_page::OpenContainer;
use crate::theme::MONO_FONT;

/// A page's title, a line under it, and figures to the right, such as
/// `12 images`.
pub fn page_heading(
    title: &'static str,
    subtitle: &'static str,
    figures: Vec<(String, &'static str)>,
    cx: &App,
) -> impl IntoElement {
    let theme = cx.theme();
    let figure = |(value, label): (String, &'static str)| {
        h_flex()
            .gap_2()
            .px_3()
            .py_1p5()
            .rounded_lg()
            .border_1()
            .border_color(theme.border)
            .child(
                div()
                    .font_family(MONO_FONT)
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(value),
            )
            .child(div().text_color(theme.muted_foreground).child(label))
    };
    h_flex()
        .items_end()
        .justify_between()
        .gap_6()
        .child(
            v_flex()
                .gap_1()
                .child(div().text_3xl().font_weight(FontWeight::BOLD).child(title))
                .child(div().text_color(theme.muted_foreground).child(subtitle)),
        )
        .child(h_flex().gap_2().children(figures.into_iter().map(figure)))
}

/// A column title that sorts the table when clicked, with an arrow while
/// it is the sorted column. The caller adds the click handler.
pub fn sort_title(
    id: impl Into<ElementId>,
    title: &'static str,
    active: bool,
    descending: bool,
    cx: &App,
) -> Stateful<Div> {
    let foreground = cx.theme().foreground;
    let arrow = if descending {
        IconName::ArrowDown
    } else {
        IconName::ArrowUp
    };
    h_flex()
        .id(id)
        .gap_1()
        .cursor_pointer()
        .hover(|title| title.text_color(foreground))
        .when(active, |title| title.text_color(foreground))
        .child(title)
        .when(active, |title| title.child(Icon::new(arrow).size_3p5()))
}

/// A table's header row, in the muted, semibold style of every table.
pub fn table_header(cx: &App) -> Div {
    let theme = cx.theme();
    h_flex()
        .flex_none()
        .h(px(40.))
        .px_3()
        .border_b_1()
        .border_color(theme.border)
        .text_sm()
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme.muted_foreground)
}

/// A value that can be selected and copied, in the monospace font.
pub fn detail_value(id: impl Into<SharedString>, text: String) -> AnyElement {
    div()
        .min_w_0()
        .font_family(MONO_FONT)
        .text_sm()
        .child(SelectableText::new(id.into(), text))
        .into_any_element()
}

/// A key on the left, its value on the right.
pub fn detail_row(key: impl Into<SharedString>, value: AnyElement, cx: &App) -> AnyElement {
    h_flex()
        .items_start()
        .gap_4()
        .py_1()
        .child(
            div()
                .flex_none()
                .w(px(200.))
                .truncate()
                .text_sm()
                .text_color(cx.theme().muted_foreground)
                .child(key.into()),
        )
        .child(div().flex_1().min_w_0().child(value))
        .into_any_element()
}

/// A titled group of rows, with "None" when it has none.
pub fn detail_section(title: &'static str, rows: Vec<AnyElement>, cx: &App) -> impl IntoElement {
    let muted = cx.theme().muted_foreground;
    v_flex()
        .gap_1()
        .child(
            div()
                .text_lg()
                .font_weight(FontWeight::SEMIBOLD)
                .pb_1()
                .child(title),
        )
        .when(rows.is_empty(), |section| {
            section.child(div().text_sm().text_color(muted).child("None"))
        })
        .children(rows)
}

/// Rows for keys and values, such as labels, each value selectable.
pub fn pair_rows(prefix: &str, pairs: &[(String, String)], cx: &App) -> Vec<AnyElement> {
    pairs
        .iter()
        .map(|(key, value)| {
            detail_row(
                key.clone(),
                detail_value(format!("{prefix}:{key}"), value.clone()),
                cx,
            )
        })
        .collect()
}

/// A small rounded tag, such as `anonymous` or `built-in`.
pub fn badge(text: &'static str, cx: &App) -> Div {
    let theme = cx.theme();
    div()
        .flex_none()
        .px_1p5()
        .rounded(theme.radius)
        .border_1()
        .border_color(theme.border)
        .text_xs()
        .text_color(theme.muted_foreground)
        .child(text)
}

/// A container's status and name; a click opens its page.
pub fn container_link<V: EventEmitter<OpenContainer>>(
    id: impl Into<ElementId>,
    container: &Container,
    cx: &mut Context<V>,
) -> Stateful<Div> {
    let foreground = cx.theme().foreground;
    let open = container.id.clone();
    h_flex()
        .id(id)
        .flex_none()
        .gap_2()
        .cursor_pointer()
        .child(status_dot(container.state, cx))
        .child(
            div()
                .font_weight(FontWeight::MEDIUM)
                .hover(move |name| name.underline().text_color(foreground))
                .child(container.name.clone()),
        )
        .on_click(cx.listener(move |_, _, _, cx| cx.emit(OpenContainer(open.clone()))))
}

/// "1 container", "3 containers".
pub fn containers_text(count: usize) -> String {
    match count {
        1 => "1 container".to_owned(),
        n => format!("{n} containers"),
    }
}

/// A time as `2026-11-22 15:35 UTC (5d ago)`, for a details view.
pub fn date_text(time: SystemTime, now: SystemTime) -> String {
    let seconds = time
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|since| since.as_secs())
        .unwrap_or_default();
    let (days, of_day) = (seconds / 86_400, seconds % 86_400);
    let (year, month, day) = civil_from_days(days as i64);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02} UTC ({})",
        of_day / 3_600,
        of_day % 3_600 / 60,
        age_text(Some(time), now)
    )
}

/// The date `days` after 1970-01-01, by Howard Hinnant's algorithm.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let days = days + 719_468;
    let era = days.div_euclid(146_097);
    let day_of_era = days - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = (day_of_year - (153 * month_index + 2) / 5 + 1) as u32;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    } as u32;
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, SystemTime};

    // Not `super::*`: that brings in GPUI's own `test` macro.
    use super::{civil_from_days, containers_text, date_text};

    #[test]
    fn formats_dates_in_utc() {
        let at = |seconds| SystemTime::UNIX_EPOCH + Duration::from_secs(seconds);
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(19_782), (2024, 2, 29));
        assert_eq!(
            date_text(at(1_700_000_000), at(1_700_000_000 + 3 * 86_400)),
            "2023-11-14 22:13 UTC (3d ago)"
        );
    }

    #[test]
    fn counts_containers() {
        assert_eq!(containers_text(1), "1 container");
        assert_eq!(containers_text(0), "0 containers");
    }
}
