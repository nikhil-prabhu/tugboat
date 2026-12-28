//! The "Create a volume" dialog: an optional name, checked as it is typed,
//! and the local driver.

use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{ActiveTheme as _, WindowExt as _, v_flex};
use gpui_kit::*;
use tugboat_engine::{RequestError, name_problem};

use crate::containers::ContainersState;
use crate::create_forms::{Note, Submit, buttons, failure, field};
use crate::runtime::Tokio;

/// Docker made the volume; its name.
pub struct VolumeCreated(pub String);

pub struct CreateVolumeForm {
    containers: Entity<ContainersState>,
    name: Entity<InputState>,
    submit: Submit,
    _request: Option<Task<()>>,
}

impl EventEmitter<VolumeCreated> for CreateVolumeForm {}

impl CreateVolumeForm {
    fn new(
        containers: Entity<ContainersState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("Docker picks one"));
        cx.subscribe_in(&name, window, |this, _, event: &InputEvent, window, cx| {
            match event {
                // A new value clears the engine's last answer, which was
                // about the old one.
                InputEvent::Change => {
                    if matches!(this.submit, Submit::Failed(_)) {
                        this.submit = Submit::Editing;
                    }
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => this.create(window, cx),
                _ => {}
            }
        })
        .detach();
        Self {
            containers,
            name,
            submit: Submit::Editing,
            _request: None,
        }
    }

    /// The name typed, without spaces around it; `None` when blank.
    fn typed_name(&self, cx: &App) -> Option<String> {
        let name = self.name.read(cx).value().trim().to_owned();
        (!name.is_empty()).then_some(name)
    }

    /// Why the typed name would be refused, if it would.
    fn problem(&self, cx: &App) -> Option<String> {
        let name = self.typed_name(cx)?;
        if let Some(problem) = name_problem(&name) {
            return Some(problem);
        }
        let taken = self
            .containers
            .read(cx)
            .list()
            .volumes()
            .iter()
            .any(|volume| volume.name == name);
        taken.then(|| format!("A volume named {name} already exists."))
    }

    fn create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.submit.is_creating() || self.problem(cx).is_some() {
            return;
        }
        self.submit = Submit::Creating;
        cx.notify();
        let name = self.typed_name(cx);
        let client = self.containers.read(cx).client().clone();
        let request =
            Tokio::handle(cx).spawn(async move { client.create_volume(name.as_deref()).await });
        self._request = Some(cx.spawn_in(window, async move |this, cx| {
            let result = request
                .await
                .unwrap_or_else(|_| Err(RequestError::Other("The request stopped.".into())));
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(name) => {
                    window.close_dialog(cx);
                    cx.emit(VolumeCreated(name));
                }
                Err(error) => {
                    this.submit = Submit::Failed(error.to_string());
                    cx.notify();
                }
            });
        }));
    }
}

impl Render for CreateVolumeForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let problem = self.problem(cx);
        let ready = problem.is_none();
        let note = match problem {
            Some(problem) => Note::Problem(problem),
            None => Note::Hint("Optional. Letters, digits, and _ . -"),
        };
        let input = Input::new(&self.name).disabled(self.submit.is_creating());
        let create = cx.listener(|this, _, window, cx| this.create(window, cx));
        v_flex()
            .gap_4()
            .child(field("Name", input, note, cx))
            .child(
                div()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
            )
            .children(failure(&self.submit, cx))
            .child(buttons("Create volume", &self.submit, ready, create))
    }
}

/// Open the dialog. `on_created` runs with the new volume's name once
/// Docker has made it and the dialog has closed.
pub fn open(
    containers: Entity<ContainersState>,
    window: &mut Window,
    cx: &mut App,
    on_created: impl Fn(&VolumeCreated, &mut Window, &mut App) + 'static,
) {
    let form = cx.new(|cx| CreateVolumeForm::new(containers, window, cx));
    window
        .subscribe(&form, cx, move |_, event, window, cx| {
            on_created(event, window, cx)
        })
        .detach();
    window.open_dialog(cx, {
        let form = form.clone();
        move |dialog, _, _| {
            dialog
                .title("Create a volume")
                .width(px(460.))
                .child(form.clone())
        }
    });
    // After opening: the dialog takes the focus as it opens.
    let name = form.read(cx).name.clone();
    name.update(cx, |name, cx| name.focus(window, cx));
}
