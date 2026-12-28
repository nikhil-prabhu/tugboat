//! The "Create a network" dialog: a name, an optional subnet and gateway,
//! each checked as it is typed, and whether the network is internal. The
//! driver is always `bridge`.

use std::net::IpAddr;

use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{ActiveTheme as _, Disableable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::*;
use tugboat_engine::{NewNetwork, RequestError, Subnet, parse_gateway};

use crate::containers::ContainersState;
use crate::create_forms::{Note, Submit, buttons, failure, field};
use crate::runtime::Tokio;

/// Docker made the network; its id and name.
pub struct NetworkCreated {
    pub id: String,
    pub name: String,
}

pub struct CreateNetworkForm {
    containers: Entity<ContainersState>,
    name: Entity<InputState>,
    subnet: Entity<InputState>,
    gateway: Entity<InputState>,
    internal: bool,
    submit: Submit,
    _request: Option<Task<()>>,
}

impl EventEmitter<NetworkCreated> for CreateNetworkForm {}

/// What the form holds, checked: the network to ask for, or a problem for
/// each field that has one.
struct Checked {
    name: Result<String, Option<String>>,
    subnet: Result<Option<Subnet>, String>,
    gateway: Result<Option<IpAddr>, String>,
}

impl Checked {
    /// The network, when every field is fine.
    fn network(&self, internal: bool) -> Option<NewNetwork> {
        Some(NewNetwork {
            name: self.name.clone().ok()?,
            subnet: self.subnet.clone().ok()?,
            gateway: self.gateway.clone().ok()?,
            internal,
        })
    }
}

impl CreateNetworkForm {
    fn new(
        containers: Entity<ContainersState>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = |placeholder: &'static str, window: &mut Window, cx: &mut Context<Self>| {
            cx.new(|cx| InputState::new(window, cx).placeholder(placeholder))
        };
        let name = input("my-network", window, cx);
        let subnet = input("172.30.0.0/16", window, cx);
        let gateway = input("172.30.0.1", window, cx);
        for field in [&name, &subnet, &gateway] {
            cx.subscribe_in(field, window, |this, _, event: &InputEvent, window, cx| {
                match event {
                    // A change clears the engine's last answer, which was
                    // about what was there before.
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
        }
        Self {
            containers,
            name,
            subnet,
            gateway,
            internal: false,
            submit: Submit::Editing,
            _request: None,
        }
    }

    fn text(input: &Entity<InputState>, cx: &App) -> String {
        input.read(cx).value().trim().to_owned()
    }

    fn check(&self, cx: &App) -> Checked {
        let list = self.containers.read(cx).list();
        // Docker takes any name for a network; only an empty or taken one
        // is refused. An empty one is not called a problem: the field
        // says it is needed.
        let name = Self::text(&self.name, cx);
        let name = if name.is_empty() {
            Err(None)
        } else if list.networks().iter().any(|network| network.name == name) {
            Err(Some(format!("A network named {name} already exists.")))
        } else {
            Ok(name)
        };

        let subnet = Self::text(&self.subnet, cx);
        let subnet = if subnet.is_empty() {
            Ok(None)
        } else {
            Subnet::parse(&subnet).and_then(|subnet| {
                // Docker refuses an overlap too, without saying with what.
                let clash = list.networks().iter().find_map(|network| {
                    network.subnets.iter().find_map(|theirs| {
                        let theirs = Subnet::parse(theirs).ok()?;
                        theirs
                            .overlaps(&subnet)
                            .then(|| format!("Overlaps {theirs}, the network {}.", network.name))
                    })
                });
                match clash {
                    Some(clash) => Err(clash),
                    None => Ok(Some(subnet)),
                }
            })
        };

        let gateway = Self::text(&self.gateway, cx);
        let gateway = if gateway.is_empty() {
            Ok(None)
        } else {
            match &subnet {
                Ok(subnet) => parse_gateway(&gateway, subnet.as_ref()).map(Some),
                // Nothing to say until the subnet is right.
                Err(_) => Ok(None),
            }
        };
        Checked {
            name,
            subnet,
            gateway,
        }
    }

    fn create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.submit.is_creating() {
            return;
        }
        let Some(network) = self.check(cx).network(self.internal) else {
            return;
        };
        self.submit = Submit::Creating;
        cx.notify();
        let client = self.containers.read(cx).client().clone();
        let name = network.name.clone();
        let request = Tokio::handle(cx).spawn(async move { client.create_network(&network).await });
        self._request = Some(cx.spawn_in(window, async move |this, cx| {
            let result = request
                .await
                .unwrap_or_else(|_| Err(RequestError::Other("The request stopped.".into())));
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(id) => {
                    window.close_dialog(cx);
                    cx.emit(NetworkCreated { id, name });
                }
                Err(error) => {
                    this.submit = Submit::Failed(error.to_string());
                    cx.notify();
                }
            });
        }));
    }
}

impl Render for CreateNetworkForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let checked = self.check(cx);
        let ready = checked.network(self.internal).is_some();
        let creating = self.submit.is_creating();
        let note = |result: Result<(), String>, hint| match result {
            Ok(()) => Note::Hint(hint),
            Err(problem) => Note::Problem(problem),
        };
        let name_note = match checked.name {
            Err(Some(problem)) => Note::Problem(problem),
            _ => Note::Hint("Required."),
        };
        let subnet_note = note(
            checked.subnet.map(drop),
            "Optional. Docker picks a free one.",
        );
        let gateway_note = note(
            checked.gateway.map(drop),
            "Optional. Docker picks the subnet's first address.",
        );
        let muted = cx.theme().muted_foreground;
        let create = cx.listener(|this, _, window, cx| this.create(window, cx));
        v_flex()
            .gap_4()
            .child(field(
                "Name",
                Input::new(&self.name).disabled(creating),
                name_note,
                cx,
            ))
            .child(
                h_flex()
                    .items_start()
                    .gap_4()
                    .child(
                        field(
                            "Subnet",
                            Input::new(&self.subnet).disabled(creating),
                            subnet_note,
                            cx,
                        )
                        .flex_1()
                        .min_w_0(),
                    )
                    .child(
                        field(
                            "Gateway",
                            Input::new(&self.gateway).disabled(creating),
                            gateway_note,
                            cx,
                        )
                        .flex_1()
                        .min_w_0(),
                    ),
            )
            .child(
                v_flex()
                    .gap_1p5()
                    .child(
                        Switch::new("internal-network")
                            .checked(self.internal)
                            .disabled(creating)
                            .label("Internal")
                            .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                this.internal = *checked;
                                cx.notify();
                            })),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(muted)
                            .child("No outside access: its containers reach only each other."),
                    ),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(muted)
            )
            .children(failure(&self.submit, cx))
            .child(buttons("Create network", &self.submit, ready, create))
    }
}

/// Open the dialog. `on_created` runs once Docker has made the network and
/// the dialog has closed.
pub fn open(
    containers: Entity<ContainersState>,
    window: &mut Window,
    cx: &mut App,
    on_created: impl Fn(&NetworkCreated, &mut Window, &mut App) + 'static,
) {
    let form = cx.new(|cx| CreateNetworkForm::new(containers, window, cx));
    window
        .subscribe(&form, cx, move |_, event, window, cx| {
            on_created(event, window, cx)
        })
        .detach();
    window.open_dialog(cx, {
        let form = form.clone();
        move |dialog, _, _| {
            dialog
                .title("Create a network")
                .width(px(560.))
                .child(form.clone())
        }
    });
    // After opening: the dialog takes the focus as it opens.
    let name = form.read(cx).name.clone();
    name.update(cx, |name, cx| name.focus(window, cx));
}
