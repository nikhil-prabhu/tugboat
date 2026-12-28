//! The parts the dialogs that create resources share: a labelled field
//! with a hint or the reason its value is refused, the engine's error when
//! creating fails, and the Cancel and Create buttons.

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use gpui_kit::assets::IconName;

/// Where a form's request stands.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Submit {
    #[default]
    Editing,
    Creating,
    /// The engine's reason. What was typed stays, to be corrected.
    Failed(String),
}

impl Submit {
    pub fn is_creating(&self) -> bool {
        *self == Self::Creating
    }
}

/// What to show under a field.
pub enum Note {
    Hint(&'static str),
    /// Why the value is refused.
    Problem(String),
}

/// A field: its label, the control, and a hint or a problem below.
pub fn field(label: &'static str, control: impl IntoElement, note: Note, cx: &App) -> Div {
    let theme = cx.theme();
    let (text, color) = match note {
        Note::Hint(hint) => (SharedString::from(hint), theme.muted_foreground),
        Note::Problem(problem) => (SharedString::from(problem), theme.danger),
    };
    v_flex()
        .gap_1p5()
        .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(label))
        .child(control)
        .child(div().text_sm().text_color(color).child(text))
}

/// The engine's error after a failed request, if there is one.
pub fn failure(submit: &Submit, cx: &App) -> Option<Div> {
    let Submit::Failed(message) = submit else {
        return None;
    };
    let theme = cx.theme();
    Some(
        h_flex()
            .items_start()
            .gap_2()
            .p_3()
            .rounded(theme.radius)
            .border_1()
            .border_color(theme.danger)
            .text_sm()
            .child(
                Icon::new(IconName::CircleAlert)
                    .text_color(theme.danger)
                    .mt_0p5(),
            )
            .child(div().flex_1().child(message.clone())),
    )
}

/// Cancel, which closes the dialog, and the button that creates. Create is
/// disabled while the form has a problem, and spins while the request runs.
pub fn buttons(
    create_label: &'static str,
    submit: &Submit,
    ready: bool,
    on_create: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Div {
    let creating = submit.is_creating();
    h_flex()
        .justify_end()
        .gap_2()
        .child(
            Button::new("cancel-create")
                .outline()
                .label("Cancel")
                .on_click(|_, window, cx| {
                    use gpui_kit::component::WindowExt as _;
                    window.close_dialog(cx);
                }),
        )
        .child(
            Button::new("create")
                .primary()
                .label(create_label)
                .loading(creating)
                .disabled(creating || !ready)
                .when(!creating && ready, |button| button.on_click(on_create)),
        )
}
