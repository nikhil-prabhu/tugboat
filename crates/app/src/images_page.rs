//! The Images page: the engine's images with their size and use, pulling
//! with progress, deleting, and removing dangling images.

use std::collections::HashMap;
use std::time::SystemTime;

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::dialog::DialogButtonProps;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::progress::Progress;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _, WindowExt as _, h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tugboat_engine::Image;

use crate::container_table::{ROW_HEIGHT, age_text, image_chip};
use crate::containers::{Connection, ContainersState};
use crate::containers_page::{OpenContainer, describe_failure, notice};
use crate::image_actions::{ImageActions, PullState};
use crate::image_table::{ImageFilter, ImageSort, ImageSortColumn, image_rows, totals};
use crate::list_keys::{
    self, DeleteRow, ListKeys, Motion, SelectFirst, SelectLast, SelectNext, SelectPageDown,
    SelectPageUp, SelectPrev, mark_row,
};
use crate::log_buffer::thousands;
use crate::notices::Notice;
use crate::page_parts::{containers_text, page_heading, sort_title, table_header};
use crate::run_container::{self, ContainerStarted};
use crate::stats_history::bytes;
use crate::theme::MONO_FONT;

/// The table's columns, in order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ImageCol {
    Tag,
    Id,
    Size,
    Created,
    InUse,
    Actions,
}

impl ImageCol {
    const ALL: [ImageCol; 6] = [
        Self::Tag,
        Self::Id,
        Self::Size,
        Self::Created,
        Self::InUse,
        Self::Actions,
    ];

    fn title(self) -> &'static str {
        match self {
            Self::Tag => "Image",
            Self::Id => "Image ID",
            Self::Size => "Size",
            Self::Created => "Created",
            Self::InUse => "In use",
            Self::Actions => "Actions",
        }
    }

    fn sort(self) -> Option<ImageSortColumn> {
        match self {
            Self::Tag => Some(ImageSortColumn::Tag),
            Self::Size => Some(ImageSortColumn::Size),
            Self::Created => Some(ImageSortColumn::Created),
            _ => None,
        }
    }

    /// A cell sized for this column, as the containers table sizes its own.
    fn cell(self) -> Div {
        let (basis, grow, min) = match self {
            Self::Tag => (320., 4., 160.),
            Self::Id => (124., 0., 112.),
            Self::Size => (100., 0., 90.),
            Self::Created => (90., 0., 80.),
            Self::InUse => (130., 1., 100.),
            Self::Actions => (104., 0., 104.),
        };
        let cell = div()
            .flex_basis(px(basis))
            .flex_grow(grow)
            .min_w(px(min))
            .overflow_hidden()
            .pr_4();
        if grow == 0. {
            cell.flex_shrink_0()
        } else {
            cell.flex_shrink_1()
        }
    }
}

pub struct ImagesPage {
    containers: Entity<ContainersState>,
    actions: Entity<ImageActions>,
    search: Entity<InputState>,
    filter: ImageFilter,
    sort: ImageSort,
    /// Indices into the image list of the rows shown, in order.
    rows: Vec<usize>,
    /// The list's focus, scroll position and cursor row.
    keys: ListKeys,
    /// How many containers use each image, by id.
    in_use: HashMap<String, usize>,
}

// A container run from an image opens its page.
impl EventEmitter<OpenContainer> for ImagesPage {}

impl ImagesPage {
    pub fn new(
        containers: Entity<ContainersState>,
        actions: Entity<ImageActions>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search by tag or ID"));
        cx.observe(&containers, |this, _, cx| {
            this.refresh_rows(cx);
            cx.notify();
        })
        .detach();
        cx.observe(&actions, |_, _, cx| cx.notify()).detach();
        // Enter in the search box moves to the list, at its first row.
        cx.subscribe_in(
            &search,
            window,
            |this, search, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    this.filter.query = search.read(cx).value().to_string();
                    this.refresh_rows(cx);
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => this.focus_list(window, cx),
                _ => {}
            },
        )
        .detach();
        // Results of pulls, deletes and the prune, as notifications.
        cx.subscribe_in(&actions, window, |_, _, notice: &Notice, window, cx| {
            notice.show(window, cx)
        })
        .detach();

        let keys = ListKeys::watched(window, cx);
        let mut page = Self {
            containers,
            actions,
            search,
            filter: ImageFilter::default(),
            sort: ImageSort::default(),
            rows: Vec::new(),
            keys,
            in_use: HashMap::new(),
        };
        page.refresh_rows(cx);
        page
    }

    fn refresh_rows(&mut self, cx: &App) {
        let list = self.containers.read(cx).list();
        self.in_use = list
            .images()
            .iter()
            .map(|image| (image.id.clone(), list.containers_using(&image.id)))
            .collect();
        let in_use = &self.in_use;
        self.rows = image_rows(
            list.images(),
            |image| in_use.get(&image.id).copied().unwrap_or_default(),
            &self.filter,
            self.sort,
        );
        let images = self.containers.read(cx).list().images();
        let keys: Vec<&str> = self
            .rows
            .iter()
            .map(|&ix| images.get(ix).map_or("", |item| item.id.as_str()))
            .collect();
        self.keys.cursor.follow(&keys);
    }

    fn row_key(&self, row: usize, cx: &App) -> String {
        self.image(row, cx)
            .map(|item| item.id.clone())
            .unwrap_or_default()
    }

    /// Give the list the keyboard.
    pub fn focus_list(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.keys.focus.focus(window, cx);
        cx.notify();
    }

    /// Escape: from the search box to the list.
    pub fn escape(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .search
            .read(cx)
            .focus_handle(cx)
            .contains_focused(window, cx)
        {
            self.focus_list(window, cx);
        }
    }

    pub fn focus_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search
            .update(cx, |search, cx| search.focus(window, cx));
    }

    fn step(&mut self, motion: Motion, cx: &mut Context<Self>) {
        if let Some(row) = self.keys.step(motion, self.rows.len()) {
            let key = self.row_key(row, cx);
            self.keys.cursor.set(row, key);
            cx.notify();
        }
    }

    /// Delete the cursor's image, unless its Delete button is disabled.
    fn delete_row(&mut self, _: &DeleteRow, window: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = self
            .keys
            .cursor
            .row()
            .and_then(|row| self.image(row, cx))
            .cloned()
        else {
            return;
        };
        if self.in_use.get(&item.id).copied().unwrap_or_default() == 0
            && !self.actions.read(cx).is_removing(&item.id)
        {
            self.confirm_delete(item, window, cx);
        }
    }

    fn image<'a>(&self, row: usize, cx: &'a App) -> Option<&'a Image> {
        let ix = *self.rows.get(row)?;
        self.containers.read(cx).list().images().get(ix)
    }

    fn render_heading(&self, cx: &App) -> impl IntoElement {
        let totals = totals(self.containers.read(cx).list().images());
        page_heading(
            "Images",
            "Every image on this engine, updated as it changes.",
            vec![
                (thousands(totals.count), "images"),
                (bytes(totals.size as f64), "in all"),
                (thousands(totals.dangling), "dangling"),
            ],
            cx,
        )
    }

    fn render_toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let actions = self.actions.read(cx);
        let totals = totals(self.containers.read(cx).list().images());
        let running = actions.running_pulls();
        let pruning = actions.is_pruning();
        h_flex()
            .gap_5()
            .child(
                div().w(px(420.)).child(
                    Input::new(&self.search)
                        .prefix(Icon::new(IconName::Search).text_color(muted))
                        .cleanable(true),
                ),
            )
            .child(
                Switch::new("unused-only")
                    .checked(self.filter.unused_only)
                    .label("Only show unused images")
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        this.filter.unused_only = *checked;
                        this.refresh_rows(cx);
                        cx.notify();
                    })),
            )
            .child(div().flex_1())
            .child(
                Button::new("prune")
                    .outline()
                    .small()
                    .icon(IconName::Trash)
                    .label(format!("Remove dangling ({})", totals.dangling))
                    .loading(pruning)
                    .disabled(pruning || totals.dangling == 0)
                    .on_click(cx.listener(|this, _, window, cx| this.confirm_prune(window, cx))),
            )
            .child(
                Button::new("pull")
                    .primary()
                    .small()
                    .icon(IconName::CloudDownload)
                    .label(match running {
                        0 => "Pull image".to_owned(),
                        n => format!("Pulling ({n})"),
                    })
                    .on_click(cx.listener(|this, _, window, cx| {
                        open_pull_dialog(this.actions.clone(), window, cx);
                    })),
            )
    }

    fn render_body(&self, cx: &mut Context<Self>) -> AnyElement {
        let list = self.containers.read(cx).list();
        match list.connection() {
            Connection::Connecting => {
                notice(IconName::Package, "Connecting to Docker…".into(), None, cx)
            }
            Connection::Failed { error, .. } => {
                let host = list.endpoint().map(|e| e.host.clone()).unwrap_or_default();
                let (title, detail) = describe_failure(error, &host);
                notice(IconName::Unplug, title, Some(detail), cx)
            }
            Connection::Connected if self.rows.is_empty() => {
                if self.filter.is_active() {
                    notice(
                        IconName::Search,
                        "No images match".into(),
                        Some("Try another search, or show used images too.".into()),
                        cx,
                    )
                } else {
                    notice(
                        IconName::Package,
                        "No images yet".into(),
                        Some("Pull one to get started.".into()),
                        cx,
                    )
                }
            }
            Connection::Connected => self.render_list(cx),
        }
    }

    fn render_list(&self, cx: &mut Context<Self>) -> AnyElement {
        let header = table_header(cx).children(ImageCol::ALL.map(|col| {
            let cell = col.cell();
            let Some(column) = col.sort() else {
                return cell.child(col.title());
            };
            let active = self.sort.column == column;
            cell.child(
                sort_title(
                    ("image-sort", col as usize),
                    col.title(),
                    active,
                    self.sort.descending,
                    cx,
                )
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.sort = this.sort.clicked(column);
                    this.refresh_rows(cx);
                    cx.notify();
                })),
            )
        }));

        let rows = uniform_list(
            "images",
            self.rows.len(),
            cx.processor(|this, range: std::ops::Range<usize>, _window, cx| {
                let now = SystemTime::now();
                range
                    .filter_map(|row| {
                        let cursor = this.keys.shows_cursor(row);
                        let element = this.render_row(row, now, cx)?;
                        Some(mark_row(element, cursor, cx))
                    })
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.keys.scroll)
        .flex_1()
        .min_h_0();

        v_flex()
            .size_full()
            .child(header)
            .child(rows)
            .into_any_element()
    }

    fn render_row(
        &self,
        row: usize,
        now: SystemTime,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let image = self.image(row, cx)?.clone();
        let in_use = self.in_use.get(&image.id).copied().unwrap_or_default();
        let actions = self.actions.read(cx);
        let removing = actions.is_removing(&image.id);
        let pulling = image
            .tags
            .first()
            .is_some_and(|tag| actions.is_pulling(tag));
        let theme = cx.theme();
        let (muted, border) = (theme.muted_foreground, theme.border);

        // The first tag as a chip; the others in a tooltip.
        let more_tags: Vec<String> = image.tags.iter().skip(1).cloned().collect();
        let tags = h_flex()
            .gap_2()
            .min_w_0()
            .child(image_chip(
                ("image", row),
                &image.name(),
                image.page.clone(),
                cx,
            ))
            .when(!more_tags.is_empty(), |tags| {
                let list = more_tags.join("\n");
                tags.child(
                    div()
                        .id(("more-tags", row))
                        .flex_none()
                        .text_sm()
                        .text_color(muted)
                        .child(format!("+{}", more_tags.len()))
                        .tooltip(move |window, cx| Tooltip::new(list.clone()).build(window, cx)),
                )
            });

        let mono = |text: String| {
            div()
                .truncate()
                .font_family(MONO_FONT)
                .text_sm()
                .child(text)
        };
        let use_text = match in_use {
            0 => "Unused".to_owned(),
            n => containers_text(n),
        };

        let pull_again = image.tags.first().cloned().map(|tag| {
            Button::new(("pull-again", row))
                .ghost()
                .small()
                .icon(IconName::RotateCw)
                .tooltip(format!("Pull {tag} again"))
                .loading(pulling)
                .disabled(pulling)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.actions
                        .update(cx, |actions, cx| actions.pull(&tag, cx));
                    open_pull_dialog(this.actions.clone(), window, cx);
                }))
        });
        let delete_tooltip = match in_use {
            0 => "Delete".to_owned(),
            _ => format!("Used by {use_text}; delete those first"),
        };
        // By its first tag, or by id when it has none.
        let reference = image
            .tags
            .first()
            .cloned()
            .unwrap_or_else(|| image.id.clone());
        let run = Button::new(("run-image", row))
            .ghost()
            .small()
            // Green, as Start is on the Containers page.
            .icon(Icon::new(IconName::Play).text_color(cx.theme().success))
            .tooltip("Run a container")
            .on_click(cx.listener(move |this, _, window, cx| {
                this.open_run(Some(reference.clone()), window, cx);
            }));
        let delete = Button::new(("delete-image", row))
            .ghost()
            .small()
            .icon(IconName::Trash)
            .tooltip(delete_tooltip)
            .loading(removing)
            .disabled(removing || in_use > 0)
            .on_click(cx.listener({
                let image = image.clone();
                move |this, _, window, cx| this.confirm_delete(image.clone(), window, cx)
            }));

        let row = h_flex()
            .id(("image-row", row))
            .w_full()
            .h(ROW_HEIGHT)
            .px_3()
            .border_b_1()
            .border_color(border.opacity(0.6))
            .child(ImageCol::Tag.cell().child(tags))
            .child(
                ImageCol::Id
                    .cell()
                    .child(mono(image.short_id().to_owned()).text_color(muted)),
            )
            .child(ImageCol::Size.cell().child(mono(bytes(image.size as f64))))
            .child(
                ImageCol::Created
                    .cell()
                    .child(div().text_color(muted).child(age_text(image.created, now))),
            )
            .child(
                ImageCol::InUse.cell().child(
                    div()
                        .truncate()
                        .when(in_use == 0, |text| text.text_color(muted))
                        .child(use_text),
                ),
            )
            .child(
                ImageCol::Actions.cell().child(
                    h_flex()
                        .gap_1()
                        .child(run)
                        .child(match pull_again {
                            Some(button) => button.into_any_element(),
                            None => div().size(px(28.)).flex_none().into_any_element(),
                        })
                        .child(delete),
                ),
            );
        Some(row.into_any_element())
    }

    /// Open the "Run a container" dialog for `image`. The container's page
    /// opens once it has started.
    fn open_run(&mut self, image: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let page = cx.entity().downgrade();
        run_container::open(
            self.containers.clone(),
            image,
            window,
            cx,
            move |ContainerStarted(id), _, cx| {
                let _ = page.update(cx, |_, cx| cx.emit(OpenContainer(id.clone())));
            },
        );
    }

    fn confirm_delete(&mut self, image: Image, window: &mut Window, cx: &mut Context<Self>) {
        let actions = self.actions.clone();
        let title = if image.is_dangling() {
            "Delete this untagged image?".to_owned()
        } else {
            format!("Delete {}?", image.name())
        };
        let mut names: Vec<String> = image.tags.clone();
        if names.is_empty() {
            names.push(format!("{} ({})", image.name(), image.short_id()));
        }
        let mut notes = Vec::new();
        if image.tags.len() > 1 {
            notes.push(format!(
                "All {} tags are removed, and the image with the last of them.",
                image.tags.len()
            ));
        }
        notes.push(format!(
            "This frees up to {}, less any layers other images share. You can pull it again later.",
            bytes(image.size as f64)
        ));
        window.open_alert_dialog(cx, move |alert, _, cx| {
            let muted = cx.theme().muted_foreground;
            let (actions, image) = (actions.clone(), image.clone());
            alert
                .confirm()
                .width(px(460.))
                .title(title.clone())
                .child(
                    v_flex()
                        .gap_3()
                        .child(v_flex().gap_0p5().children(names.iter().map(|name| {
                            div().font_weight(FontWeight::SEMIBOLD).child(name.clone())
                        })))
                        .children(
                            notes
                                .iter()
                                .map(|note| div().text_sm().text_color(muted).child(note.clone())),
                        ),
                )
                .button_props(
                    DialogButtonProps::default()
                        .ok_text("Delete")
                        .ok_variant(ButtonVariant::Danger)
                        .cancel_text("Cancel"),
                )
                .on_ok(move |_, _, cx| {
                    let image = image.clone();
                    actions.update(cx, |actions, cx| actions.remove(image, cx));
                    true
                })
        });
    }

    fn confirm_prune(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let images = self.containers.read(cx).list().images();
        let dangling: Vec<String> = images
            .iter()
            .filter(|image| image.is_dangling())
            .map(|image| format!("{} · {}", image.short_id(), bytes(image.size as f64)))
            .collect();
        if dangling.is_empty() {
            return;
        }
        let totals = totals(images);
        const SHOWN: usize = 8;
        let mut names: Vec<String> = dangling.iter().take(SHOWN).cloned().collect();
        if dangling.len() > SHOWN {
            names.push(format!("and {} more", dangling.len() - SHOWN));
        }
        let title = match totals.dangling {
            1 => "Remove 1 dangling image?".to_owned(),
            n => format!("Remove {n} dangling images?"),
        };
        let note = format!(
            "Dangling images have no tag, usually left behind when a newer version was \
             pulled or built. This frees up to {}. Tagged images are not affected.",
            bytes(totals.dangling_size as f64)
        );
        let actions = self.actions.clone();
        window.open_alert_dialog(cx, move |alert, _, cx| {
            let muted = cx.theme().muted_foreground;
            let actions = actions.clone();
            alert
                .confirm()
                .width(px(460.))
                .title(title.clone())
                .child(
                    v_flex()
                        .gap_3()
                        .child(v_flex().gap_0p5().children(names.iter().map(|name| {
                            div().font_family(MONO_FONT).text_sm().child(name.clone())
                        })))
                        .child(div().text_sm().text_color(muted).child(note.clone())),
                )
                .button_props(
                    DialogButtonProps::default()
                        .ok_text("Remove")
                        .ok_variant(ButtonVariant::Danger)
                        .cancel_text("Cancel"),
                )
                .on_ok(move |_, _, cx| {
                    actions.update(cx, |actions, cx| actions.prune(cx));
                    true
                })
        });
    }
}

impl Render for ImagesPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.keys.update_focus(window, cx);
        v_flex()
            .size_full()
            .px_8()
            .pt_7()
            .pb_4()
            .gap_6()
            .child(self.render_heading(cx))
            .child(self.render_toolbar(cx))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    // The key context and focus handle make the list's key
                    // bindings (`list_keys`) reach the handlers here while
                    // it has the focus. They sit on the body, which is
                    // drawn even while the list is empty or connecting.
                    .key_context(list_keys::CONTEXT)
                    .track_focus(&self.keys.focus)
                    .on_action(
                        cx.listener(|this, _: &SelectPrev, _, cx| this.step(Motion::Prev, cx)),
                    )
                    .on_action(
                        cx.listener(|this, _: &SelectNext, _, cx| this.step(Motion::Next, cx)),
                    )
                    .on_action(
                        cx.listener(|this, _: &SelectFirst, _, cx| this.step(Motion::First, cx)),
                    )
                    .on_action(
                        cx.listener(|this, _: &SelectLast, _, cx| this.step(Motion::Last, cx)),
                    )
                    .on_action(
                        cx.listener(|this, _: &SelectPageUp, _, cx| this.step(Motion::PageUp, cx)),
                    )
                    .on_action(cx.listener(|this, _: &SelectPageDown, _, cx| {
                        this.step(Motion::PageDown, cx)
                    }))
                    .on_action(cx.listener(Self::delete_row))
                    .child(self.render_body(cx)),
            )
    }
}

/// The pull dialog: a field for the image, and every pull with its
/// progress. Closing it leaves the pulls running; each ends with a
/// notification.
pub fn open_pull_dialog(actions: Entity<ImageActions>, window: &mut Window, cx: &mut App) {
    let input =
        cx.new(|cx| InputState::new(window, cx).placeholder("nginx:alpine, ghcr.io/owner/app:1"));
    // Enter in the field pulls too. The subscription lives as long as the
    // input, which the dialog's builder holds.
    let start = {
        let actions = actions.clone();
        move |input: &Entity<InputState>, window: &mut Window, cx: &mut App| {
            let reference = input.read(cx).value().to_string();
            if reference.trim().is_empty() {
                return;
            }
            actions.update(cx, |actions, cx| actions.pull(&reference, cx));
            input.update(cx, |input, cx| input.set_value("", window, cx));
        }
    };
    let subscription = window.subscribe(&input, cx, {
        let start = start.clone();
        move |input, event: &InputEvent, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                start(&input, window, cx);
            }
        }
    });

    // Focus the field once the dialog is open: opening it takes the focus.
    window.open_dialog(cx, {
        let input = input.clone();
        move |dialog, _, cx| {
            // Holding the subscription in the builder keeps it until the
            // dialog closes.
            let _ = &subscription;
            let theme = cx.theme();
            let (muted, danger, success) = (theme.muted_foreground, theme.danger, theme.success);
            let actions_state = actions.read(cx);
            let has_finished = actions_state.pulls().iter().any(|pull| !pull.is_running());
            let pulls = actions_state
                .pulls()
                .iter()
                .rev()
                .enumerate()
                .map(|(ix, pull)| {
                    let (status, progress) = match &pull.state {
                        PullState::Running(progress) => {
                            let mut parts = Vec::new();
                            if !progress.step.is_empty() {
                                parts.push(progress.step.clone());
                            }
                            if progress.total > 0 {
                                parts.push(format!(
                                    "{} of {}",
                                    bytes(progress.downloaded as f64),
                                    bytes(progress.total as f64)
                                ));
                            }
                            if progress.layers > 0 {
                                parts.push(format!(
                                    "{} of {} layers",
                                    progress.layers_done, progress.layers
                                ));
                            }
                            let status = if parts.is_empty() {
                                "Starting…".to_owned()
                            } else {
                                parts.join(" · ")
                            };
                            let bar = Progress::new(("pull-progress", ix))
                                .loading(progress.total == 0 && progress.layers == 0)
                                .value(progress.fraction() * 100.);
                            (div().text_color(muted).child(status), Some(bar))
                        }
                        PullState::Done(summary) => {
                            (div().text_color(success).child(summary.clone()), None)
                        }
                        PullState::Failed(message) => {
                            (div().text_color(danger).child(message.clone()), None)
                        }
                    };
                    v_flex()
                        .gap_1p5()
                        .py_2()
                        .child(
                            div()
                                .font_family(MONO_FONT)
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(pull.reference.clone()),
                        )
                        .children(progress)
                        .child(status.text_sm())
                });
            let pulls: Vec<_> = pulls.collect();
            let start = start.clone();
            let pull_button = Button::new("start-pull").primary().label("Pull").on_click({
                let input = input.clone();
                move |_, window, cx| start(&input, window, cx)
            });
            let clear = actions.clone();

            dialog.title("Pull an image").width(px(520.)).child(
                v_flex()
                    .gap_3()
                    .child(
                        h_flex()
                            .gap_2()
                            .child(div().flex_1().child(Input::new(&input)))
                            .child(pull_button),
                    )
                    .child(div().text_sm().text_color(muted).child(
                        "Without a tag, `latest` is pulled. Pulls carry on after this closes.",
                    ))
                    .when(!pulls.is_empty(), |content| {
                        content.child(v_flex().children(pulls))
                    })
                    .when(has_finished, |content| {
                        content.child(
                            h_flex().justify_end().child(
                                Button::new("clear-pulls")
                                    .ghost()
                                    .small()
                                    .label("Clear finished")
                                    .on_click(move |_, _, cx| {
                                        clear.update(cx, |actions, cx| actions.clear_finished(cx));
                                    }),
                            ),
                        )
                    }),
            )
        }
    });
    input.update(cx, |input, cx| input.focus(window, cx));
}
