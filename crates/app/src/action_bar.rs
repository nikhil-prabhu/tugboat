//! A container's action buttons, and running actions from the UI: shared by
//! the list and the detail view.

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariant, ButtonVariants as _};
use gpui_kit::component::dialog::DialogButtonProps;
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _, WindowExt as _, h_flex, v_flex,
};
use gpui_kit::*;
use tugboat_engine::{Container, ContainerAction, ContainerState};

use crate::container_actions::{self, Target, delete_confirmation};
use crate::containers::ContainersState;
use crate::terminal_panel::TerminalPanel;

/// Run `action` on `targets`; deleting asks first.
pub fn request(
    containers: &Entity<ContainersState>,
    action: ContainerAction,
    targets: Vec<Target>,
    window: &mut Window,
    cx: &mut App,
) {
    if targets.is_empty() {
        return;
    }
    if action == ContainerAction::Remove {
        confirm_delete(containers.clone(), targets, window, cx);
    } else {
        containers.update(cx, |state, cx| state.perform(action, targets, cx));
    }
}

/// A container's buttons, in its row or its detail view: the main action
/// (start, stop or unpause), a terminal, a menu with the other actions, and
/// delete. While an action runs on the container, the main button spins and
/// the action buttons are disabled.
pub fn buttons(
    ix: usize,
    containers: &Entity<ContainersState>,
    terminals: &Entity<TerminalPanel>,
    container: &Container,
    cx: &App,
) -> impl IntoElement {
    let target = Target::from(container);
    let busy = containers.read(cx).pending(&container.id).is_some();
    // An empty slot keeps the buttons in the same place on every row.
    let slot = || div().size(px(28.)).flex_none();

    let primary = match container_actions::primary(container.state) {
        Some(action) => {
            let target = target.clone();
            Button::new(("primary", ix))
                .ghost()
                .small()
                .icon(icon(action, !busy, cx))
                .tooltip(container_actions::label(action))
                .loading(busy)
                .disabled(busy)
                .on_click({
                    let containers = containers.clone();
                    move |_, window, cx| {
                        request(&containers, action, vec![target.clone()], window, cx);
                    }
                })
                .into_any_element()
        }
        None => slot().into_any_element(),
    };

    let secondary = container_actions::secondary(container.state);
    let more = if secondary.is_empty() {
        slot().into_any_element()
    } else {
        // The menu is built when it opens, in the menu's own context, so
        // it holds the containers entity rather than this page.
        let containers = containers.clone();
        let target = target.clone();
        Button::new(("more", ix))
            .ghost()
            .small()
            .icon(IconName::EllipsisVertical)
            .tooltip("More actions")
            .disabled(busy)
            .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
                secondary.iter().fold(menu, |menu, &action| {
                    let containers = containers.clone();
                    let target = target.clone();
                    menu.item(
                        PopupMenuItem::new(container_actions::label(action))
                            .icon(Icon::new(container_actions::icon(action)))
                            .on_click(move |_, _, cx| {
                                containers.update(cx, |state, cx| {
                                    state.perform(action, vec![target.clone()], cx)
                                });
                            }),
                    )
                })
            })
            .into_any_element()
    };

    let delete = Button::new(("delete", ix))
        .ghost()
        .small()
        .icon(IconName::Trash)
        .tooltip("Delete")
        .disabled(busy || !ContainerAction::Remove.is_available(container.state))
        .on_click({
            let containers = containers.clone();
            move |_, window, cx| {
                request(
                    &containers,
                    ContainerAction::Remove,
                    vec![target.clone()],
                    window,
                    cx,
                );
            }
        });

    // A shell needs a running container; the tooltip says why it is off.
    let terminal = {
        let terminals = terminals.clone();
        let container = container.clone();
        let tooltip = match container.state {
            ContainerState::Running => "Open a terminal",
            ContainerState::Paused => "Unpause the container to open a terminal",
            _ => "Start the container to open a terminal",
        };
        Button::new(("terminal", ix))
            .ghost()
            .small()
            .icon(IconName::SquareTerminal)
            .tooltip(tooltip)
            .disabled(container.state != ContainerState::Running)
            .on_click(move |_, window, cx| {
                terminals.update(cx, |panel, cx| panel.open_for(&container, window, cx));
            })
    };

    h_flex()
        .gap_1()
        .child(primary)
        .child(terminal)
        .child(more)
        .child(delete)
}

/// An action's icon. Start and unpause are green and stop is red, the
/// status colours of what they lead to, so the main buttons read at a
/// glance; the rest stay in the text colour. A disabled button greys only
/// its text, so a disabled button's icon is left uncoloured to grey with it.
pub fn icon(action: ContainerAction, enabled: bool, cx: &App) -> Icon {
    let theme = cx.theme();
    let icon = Icon::new(container_actions::icon(action));
    if !enabled {
        return icon;
    }
    match action {
        ContainerAction::Start | ContainerAction::Unpause => icon.text_color(theme.success),
        ContainerAction::Stop => icon.text_color(theme.danger),
        _ => icon,
    }
}

/// Ask before deleting `targets`, naming each, then delete them.
fn confirm_delete(
    containers: Entity<ContainersState>,
    targets: Vec<Target>,
    window: &mut Window,
    cx: &mut App,
) {
    let confirmation = delete_confirmation(&targets);
    // The builder runs on every render of the dialog, hence the clones.
    window.open_alert_dialog(cx, move |alert, _, cx| {
        let muted = cx.theme().muted_foreground;
        let containers = containers.clone();
        let targets = targets.clone();
        alert
            .confirm()
            .width(px(460.))
            .title(confirmation.title.clone())
            .child(
                v_flex()
                    .gap_3()
                    .child(v_flex().gap_0p5().children(
                        confirmation.names.iter().map(|name| {
                            div().font_weight(FontWeight::SEMIBOLD).child(name.clone())
                        }),
                    ))
                    .children(
                        confirmation
                            .notes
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
                let targets = targets.clone();
                containers.update(cx, |state, cx| {
                    state.perform(ContainerAction::Remove, targets, cx)
                });
                true
            })
    });
}
