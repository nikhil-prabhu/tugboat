//! The "Run a container" dialog: an image (pulled first when it is not on
//! the engine), and the container's name, ports, volumes, environment
//! variables, network, restart policy and command. Each is checked as it
//! is typed. Once the container has started, its page opens.

use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonGroup, ButtonVariants as _};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::progress::Progress;
use gpui_kit::component::select::{SearchableVec, Select, SelectState};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, IndexPath, Selectable as _, Sizable as _, WindowExt as _,
    h_flex, v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tokio::sync::{mpsc, oneshot};
use tugboat_engine::{
    ImageDefaults, MountSource, NewContainer, NewMount, Protocol, PublishedPort, PullProgress,
    RequestError, Restart, is_bare_shell, join_command, name_problem, split_command,
};

use crate::containers::ContainersState;
use crate::create_forms::{Note, Submit, failure, field};
use crate::runtime::{AbortOnDrop, Tokio};
use crate::stats_history::bytes;
use crate::theme::MONO_FONT;

/// The container has started; its id.
pub struct ContainerStarted(pub String);

type Choices = SearchableVec<SharedString>;

const RESTART_LABELS: [&str; 4] = ["No", "On failure", "Unless stopped", "Always"];

/// What the engine said about the image typed.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Lookup {
    /// Nothing typed.
    Empty,
    Checking,
    Local(ImageDefaults),
    /// Not on the engine: it is pulled first.
    Missing,
    Failed(String),
}

struct PortRow {
    id: usize,
    host: Entity<InputState>,
    container: Entity<InputState>,
    protocol: Protocol,
    /// Added for a port the image exposes; replaced when the image changes,
    /// unless a host port was typed.
    from_image: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MountKind {
    Volume,
    Folder,
}

struct MountRow {
    id: usize,
    kind: MountKind,
    /// One field for each kind, so switching keeps what was typed in each.
    volume: Entity<InputState>,
    folder: Entity<InputState>,
    target: Entity<InputState>,
    read_only: bool,
}

impl MountRow {
    fn source(&self) -> &Entity<InputState> {
        match self.kind {
            MountKind::Volume => &self.volume,
            MountKind::Folder => &self.folder,
        }
    }
}

struct EnvRow {
    id: usize,
    key: Entity<InputState>,
    value: Entity<InputState>,
}

/// A row checked: what it asks for, nothing when it is blank, or why it
/// will not do.
type RowCheck<T> = Result<Option<T>, String>;

/// Everything in the form, checked.
struct Checked {
    image: Option<String>,
    name: Result<Option<String>, String>,
    ports: Vec<RowCheck<PublishedPort>>,
    mounts: Vec<RowCheck<NewMount>>,
    env: Vec<RowCheck<(String, String)>>,
    command: Result<Option<Vec<String>>, String>,
}

impl Checked {
    fn container(
        &self,
        network: String,
        restart: Restart,
        interactive: bool,
    ) -> Option<NewContainer> {
        fn all<T: Clone>(rows: &[RowCheck<T>]) -> Option<Vec<T>> {
            rows.iter()
                .map(|row| row.clone().ok())
                .collect::<Option<Vec<_>>>()
                .map(|rows| rows.into_iter().flatten().collect())
        }
        Some(NewContainer {
            image: self.image.clone()?,
            name: self.name.clone().ok()?,
            ports: all(&self.ports)?,
            mounts: all(&self.mounts)?,
            env: all(&self.env)?,
            network,
            restart,
            command: self.command.clone().ok()?,
            interactive,
        })
    }
}

pub struct RunContainerForm {
    containers: Entity<ContainersState>,
    image: Entity<InputState>,
    lookup: Lookup,
    _lookup: Option<Task<()>>,
    name: Entity<InputState>,
    ports: Vec<PortRow>,
    mounts: Vec<MountRow>,
    env: Vec<EnvRow>,
    next_row: usize,
    network: Entity<SelectState<Choices>>,
    restart: Entity<SelectState<Choices>>,
    command: Entity<InputState>,
    interactive: bool,
    submit: Submit,
    /// While the image is pulled, before the container is made.
    pulling: Option<PullProgress>,
    _docker: Option<AbortOnDrop>,
    _request: Option<Task<()>>,
}

impl EventEmitter<ContainerStarted> for RunContainerForm {}

/// Read a port number; `zero` allows 0.
fn port(text: &str, zero: bool) -> Result<u16, String> {
    match text.parse::<u16>() {
        Ok(0) if !zero => Err("Ports are numbers from 1 to 65535.".to_owned()),
        Ok(port) => Ok(port),
        Err(_) if zero => Err("Ports are numbers from 1 to 65535, or 0 for any.".to_owned()),
        Err(_) => Err("Ports are numbers from 1 to 65535.".to_owned()),
    }
}

impl RunContainerForm {
    fn new(
        containers: Entity<ContainersState>,
        image: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let image_input = Self::new_input("nginx:alpine", window, cx);
        // A new image is looked up, after a pause in the typing.
        cx.subscribe_in(
            &image_input,
            window,
            |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::Change) {
                    this.look_up(window, cx);
                }
            },
        )
        .detach();

        let list = containers.read(cx).list();
        let mut networks: Vec<SharedString> = list
            .networks()
            .iter()
            .map(|network| network.name.clone().into())
            .collect();
        networks.sort();
        let bridge = networks.iter().position(|name| name == "bridge");
        let network = cx.new(|cx| {
            SelectState::new(
                SearchableVec::new(networks),
                bridge.map(|row| IndexPath::default().row(row)),
                window,
                cx,
            )
            .searchable(true)
        });
        let restart = cx.new(|cx| {
            SelectState::new(
                SearchableVec::new(RESTART_LABELS.map(SharedString::from).to_vec()),
                Some(IndexPath::default()),
                window,
                cx,
            )
        });

        let mut form = Self {
            containers,
            image: image_input,
            lookup: Lookup::Empty,
            _lookup: None,
            name: Self::new_input("Docker picks one", window, cx),
            ports: Vec::new(),
            mounts: Vec::new(),
            env: Vec::new(),
            next_row: 0,
            network,
            restart,
            command: Self::new_input("The image's own", window, cx),
            interactive: false,
            submit: Submit::Editing,
            pulling: None,
            _docker: None,
            _request: None,
        };
        if let Some(image) = image {
            form.image
                .update(cx, |input, cx| input.set_value(image, window, cx));
            form.look_up(window, cx);
        }
        form
    }

    /// A text field that clears the engine's last answer when it changes,
    /// and runs on Enter.
    fn new_input(
        placeholder: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(placeholder));
        cx.subscribe_in(
            &input,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    if matches!(this.submit, Submit::Failed(_)) {
                        this.submit = Submit::Editing;
                    }
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => this.run(window, cx),
                _ => {}
            },
        )
        .detach();
        input
    }

    fn row_id(&mut self) -> usize {
        self.next_row += 1;
        self.next_row
    }

    fn text(input: &Entity<InputState>, cx: &App) -> String {
        input.read(cx).value().trim().to_owned()
    }

    // MARK: The image

    /// Ask the engine about the image typed, once the typing pauses. An
    /// image on the engine fills in the ports it exposes.
    fn look_up(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let reference = Self::text(&self.image, cx);
        if reference.is_empty() {
            self.lookup = Lookup::Empty;
            self._lookup = None;
            self.apply_defaults(None, window, cx);
            cx.notify();
            return;
        }
        self.lookup = Lookup::Checking;
        cx.notify();
        let client = self.containers.read(cx).client().clone();
        self._lookup = Some(cx.spawn_in(window, async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(350))
                .await;
            let request = {
                let reference = reference.clone();
                let Ok(request) = this.update(cx, |_, cx| {
                    Tokio::handle(cx).spawn(async move { client.image_defaults(&reference).await })
                }) else {
                    return;
                };
                request
            };
            let result = request
                .await
                .unwrap_or_else(|_| Err(RequestError::Other("The request stopped.".into())));
            let _ = this.update_in(cx, |this, window, cx| {
                this.lookup = match result {
                    Ok(Some(defaults)) => {
                        this.apply_defaults(Some(&defaults), window, cx);
                        Lookup::Local(defaults)
                    }
                    Ok(None) => {
                        this.apply_defaults(None, window, cx);
                        Lookup::Missing
                    }
                    Err(error) => Lookup::Failed(error.to_string()),
                };
                cx.notify();
            });
        }));
    }

    /// Replace the rows added for the last image's ports, unless a host
    /// port was typed in them, with rows for this one's.
    fn apply_defaults(
        &mut self,
        defaults: Option<&ImageDefaults>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.ports
            .retain(|row| !row.from_image || !Self::text(&row.host, cx).is_empty());
        let Some(defaults) = defaults else {
            return;
        };
        for &(container, protocol) in &defaults.exposed_ports {
            let listed = self.ports.iter().any(|row| {
                row.protocol == protocol && Self::text(&row.container, cx) == container.to_string()
            });
            if !listed {
                self.add_port(Some((container, protocol)), window, cx);
            }
        }
    }

    // MARK: Rows

    fn add_port(
        &mut self,
        exposed: Option<(u16, Protocol)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = self.row_id();
        let host = Self::new_input("Not published", window, cx);
        let container = Self::new_input("80", window, cx);
        if let Some((port, _)) = exposed {
            container.update(cx, |input, cx| {
                input.set_value(port.to_string(), window, cx)
            });
        }
        self.ports.push(PortRow {
            id,
            host,
            container,
            protocol: exposed.map(|(_, protocol)| protocol).unwrap_or_default(),
            from_image: exposed.is_some(),
        });
        cx.notify();
    }

    fn add_mount(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let id = self.row_id();
        let volume = Self::new_input("Volume name", window, cx);
        let folder = Self::new_input("/path/to/folder", window, cx);
        let target = Self::new_input("/data", window, cx);
        volume.update(cx, |input, cx| input.focus(window, cx));
        self.mounts.push(MountRow {
            id,
            kind: MountKind::Volume,
            volume,
            folder,
            target,
            read_only: false,
        });
        cx.notify();
    }

    fn add_env(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let id = self.row_id();
        let key = Self::new_input("NAME", window, cx);
        let value = Self::new_input("value", window, cx);
        key.update(cx, |input, cx| input.focus(window, cx));
        self.env.push(EnvRow { id, key, value });
        cx.notify();
    }

    /// Whether the engine is on this machine, so that a folder picked here
    /// is one it can mount.
    fn engine_is_local(&self, cx: &App) -> bool {
        self.containers
            .read(cx)
            .list()
            .endpoint()
            .is_some_and(|endpoint| endpoint.host.starts_with("unix://"))
    }

    fn pick_folder(&mut self, row: usize, window: &mut Window, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Choose".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(folders))) = picked.await else {
                return;
            };
            let Some(folder) = folders.first() else {
                return;
            };
            let folder = folder.to_string_lossy().into_owned();
            let _ = this.update_in(cx, |this, window, cx| {
                if let Some(mount) = this.mounts.iter().find(|mount| mount.id == row) {
                    mount
                        .folder
                        .update(cx, |input, cx| input.set_value(folder, window, cx));
                }
            });
        })
        .detach();
    }

    // MARK: Checking

    fn check(&self, cx: &App) -> Checked {
        let list = self.containers.read(cx).list();
        let image = Some(Self::text(&self.image, cx)).filter(|image| !image.is_empty());

        let name = Self::text(&self.name, cx);
        let name = if name.is_empty() {
            Ok(None)
        } else if let Some(problem) = name_problem(&name) {
            Err(problem)
        } else if list.containers().iter().any(|c| c.name == name) {
            Err(format!("A container named {name} already exists."))
        } else {
            Ok(Some(name))
        };

        let mut published: Vec<(u16, Protocol)> = Vec::new();
        let ports = self
            .ports
            .iter()
            .map(|row| {
                let host = Self::text(&row.host, cx);
                let container = Self::text(&row.container, cx);
                if container.is_empty() {
                    return match host.is_empty() {
                        true => Ok(None),
                        false => Err("Give the container's port too.".to_owned()),
                    };
                }
                let container = port(&container, false)?;
                if host.is_empty() {
                    return Ok(None);
                }
                let host = port(&host, true)?;
                if host != 0 && published.contains(&(host, row.protocol)) {
                    return Err(format!(
                        "Host port {host}/{} is used twice.",
                        row.protocol.as_str()
                    ));
                }
                published.push((host, row.protocol));
                Ok(Some(PublishedPort {
                    host,
                    container,
                    protocol: row.protocol,
                }))
            })
            .collect();

        let local = self.engine_is_local(cx);
        let mut targets: Vec<String> = Vec::new();
        let mounts = self
            .mounts
            .iter()
            .map(|row| {
                let source = Self::text(row.source(), cx);
                let target = Self::text(&row.target, cx);
                if source.is_empty() && target.is_empty() {
                    return Ok(None);
                }
                let source = match row.kind {
                    MountKind::Volume if source.is_empty() => {
                        return Err("Give the volume's name.".to_owned());
                    }
                    MountKind::Volume if source.starts_with('/') => {
                        return Err("For a folder on this machine, pick Folder.".to_owned());
                    }
                    MountKind::Volume => match name_problem(&source) {
                        Some(problem) => return Err(problem),
                        None => MountSource::Volume(source),
                    },
                    MountKind::Folder if source.is_empty() => {
                        return Err("Choose a folder.".to_owned());
                    }
                    MountKind::Folder if !source.starts_with('/') => {
                        return Err("Write the folder's full path, starting with /.".to_owned());
                    }
                    // Docker refuses a folder that is not there. It can be
                    // checked only when Docker runs on this machine.
                    MountKind::Folder if local && !std::path::Path::new(&source).is_dir() => {
                        return Err(format!("There is no folder {source} on this machine."));
                    }
                    MountKind::Folder => MountSource::Folder(source),
                };
                if target.is_empty() {
                    return Err("Give the path inside the container.".to_owned());
                }
                if !target.starts_with('/') {
                    return Err("The path inside the container starts with /.".to_owned());
                }
                if target.trim_end_matches('/').is_empty() {
                    return Err("Pick a folder below /.".to_owned());
                }
                if targets.contains(&target) {
                    return Err(format!("{target} is mounted twice."));
                }
                targets.push(target.clone());
                Ok(Some(NewMount {
                    source,
                    target,
                    read_only: row.read_only,
                }))
            })
            .collect();

        let mut keys: Vec<String> = Vec::new();
        let env = self
            .env
            .iter()
            .map(|row| {
                let key = Self::text(&row.key, cx);
                // The value as typed: spaces may matter.
                let value = row.value.read(cx).value().to_string();
                if key.is_empty() {
                    return match value.trim().is_empty() {
                        true => Ok(None),
                        false => Err("Give the variable a name.".to_owned()),
                    };
                }
                if key.contains('=') {
                    return Err("A name can't contain =.".to_owned());
                }
                if keys.contains(&key) {
                    return Err(format!("{key} is set twice."));
                }
                keys.push(key.clone());
                Ok(Some((key, value)))
            })
            .collect();

        let command = Self::text(&self.command, cx);
        let command = if command.is_empty() {
            Ok(None)
        } else {
            split_command(&command).map(Some)
        };

        Checked {
            image,
            name,
            ports,
            mounts,
            env,
            command,
        }
    }

    fn network(&self, cx: &App) -> String {
        self.network
            .read(cx)
            .selected_value()
            .map(|name| name.to_string())
            .unwrap_or_else(|| "bridge".to_owned())
    }

    fn restart(&self, cx: &App) -> Restart {
        let label = self.restart.read(cx).selected_value().cloned();
        RESTART_LABELS
            .iter()
            .position(|candidate| label.as_ref().is_some_and(|label| label == candidate))
            .map_or(Restart::No, |ix| Restart::ALL[ix])
    }

    // MARK: Running

    /// Pull the image if the engine lacks it, then create and start the
    /// container. Closing the dialog stops it.
    fn run(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.submit.is_creating() {
            return;
        }
        let network = self.network(cx);
        let restart = self.restart(cx);
        let Some(container) = self.check(cx).container(network, restart, self.interactive) else {
            return;
        };
        self.submit = Submit::Creating;
        self.pulling = None;
        cx.notify();

        let client = self.containers.read(cx).client().clone();
        // Small: the engine sends many updates, and only the latest matters.
        let (progress, mut updates) = mpsc::channel::<PullProgress>(8);
        let (done, finished) = oneshot::channel::<Result<String, RequestError>>();
        self._docker = Some(AbortOnDrop::spawn(cx, async move {
            let result = async {
                if client.image_defaults(&container.image).await?.is_none() {
                    client.pull_image(&container.image, progress).await?;
                }
                client.run_container(&container).await
            };
            let _ = done.send(result.await);
        }));
        self._request = Some(cx.spawn_in(window, async move |this, cx| {
            // The updates end when the request does, pull or not.
            while let Some(update) = updates.recv().await {
                let updated = this.update(cx, |this, cx| {
                    this.pulling = Some(update);
                    cx.notify();
                });
                if updated.is_err() {
                    return;
                }
            }
            let result = finished
                .await
                .unwrap_or_else(|_| Err(RequestError::Other("The request stopped.".into())));
            let _ = this.update_in(cx, |this, window, cx| {
                this.pulling = None;
                this._docker = None;
                match result {
                    Ok(id) => {
                        window.close_dialog(cx);
                        cx.emit(ContainerStarted(id));
                    }
                    Err(error) => {
                        this.submit = Submit::Failed(error.to_string());
                        cx.notify();
                    }
                }
            });
        }));
    }

    // MARK: Drawing

    fn section(title: &'static str, add: Option<(&'static str, Button)>) -> Div {
        h_flex()
            .justify_between()
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(title),
            )
            .children(
                add.map(|(label, button)| button.ghost().small().icon(IconName::Plus).label(label)),
            )
    }

    fn problem_line(problem: Option<String>, cx: &App) -> Option<Div> {
        problem.map(|problem| div().text_sm().text_color(cx.theme().danger).child(problem))
    }

    fn remove_button(id: impl Into<ElementId>) -> Button {
        Button::new(id)
            .ghost()
            .small()
            .icon(IconName::Close)
            .tooltip("Remove")
    }

    fn render_image(&self, checked: &Checked, cx: &mut Context<Self>) -> Div {
        let creating = self.submit.is_creating();
        let image_note = match &self.lookup {
            Lookup::Empty => {
                Note::Hint("Required. A tag, such as nginx:alpine, or an image id.".into())
            }
            Lookup::Checking => Note::Hint("Looking for it on this machine…".into()),
            Lookup::Local(_) => Note::Hint("On this machine.".into()),
            Lookup::Missing => Note::Hint("Not on this machine: it is pulled first.".into()),
            Lookup::Failed(message) => Note::Problem(message.clone()),
        };
        let name_note = match &checked.name {
            Err(problem) => Note::Problem(problem.clone()),
            Ok(_) => Note::Hint("Optional.".into()),
        };
        h_flex()
            .items_start()
            .gap_4()
            .child(
                field(
                    "Image",
                    Input::new(&self.image).disabled(creating),
                    image_note,
                    cx,
                )
                .flex_1()
                .min_w_0(),
            )
            .child(
                field(
                    "Name",
                    Input::new(&self.name).disabled(creating),
                    name_note,
                    cx,
                )
                .flex_1()
                .min_w_0(),
            )
    }

    fn render_ports(&self, checked: &Checked, cx: &mut Context<Self>) -> Div {
        let muted = cx.theme().muted_foreground;
        let host_network = self.network(cx) == "host";
        let add = Button::new("add-port").on_click(cx.listener(|this, _, window, cx| {
            this.add_port(None, window, cx);
            if let Some(row) = this.ports.last() {
                row.host.update(cx, |input, cx| input.focus(window, cx));
            }
        }));
        let rows = self.ports.iter().zip(&checked.ports).map(|(row, check)| {
            let id = row.id;
            let protocol = row.protocol;
            v_flex()
                .gap_1()
                .child(
                    h_flex()
                        .gap_2()
                        .child(div().w(px(140.)).child(Input::new(&row.host).small()))
                        .child(div().text_color(muted).child("→"))
                        .child(div().w(px(110.)).child(Input::new(&row.container).small()))
                        .child(
                            Button::new(("port-protocol", id))
                                .outline()
                                .small()
                                .w(px(56.))
                                .label(protocol.as_str().to_uppercase())
                                .tooltip("TCP or UDP")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(row) = this.ports.iter_mut().find(|r| r.id == id) {
                                        row.protocol = match row.protocol {
                                            Protocol::Tcp => Protocol::Udp,
                                            Protocol::Udp => Protocol::Tcp,
                                        };
                                        cx.notify();
                                    }
                                })),
                        )
                        .child(div().flex_1())
                        .child(
                            Self::remove_button(("remove-port", id)).on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.ports.retain(|row| row.id != id);
                                    cx.notify();
                                },
                            )),
                        ),
                )
                .children(Self::problem_line(check.clone().err(), cx))
        });
        let hint = if host_network && !self.ports.is_empty() {
            "On the host network nothing is published: the container uses the host's ports."
        } else {
            "Host port, then the container's. Empty: not published; 0: any free port."
        };
        v_flex()
            .gap_2()
            .child(Self::section("Ports", Some(("Add port", add))))
            .children(rows)
            .child(div().text_sm().text_color(muted).child(hint))
    }

    fn render_mounts(&self, checked: &Checked, cx: &mut Context<Self>) -> Div {
        let theme = cx.theme();
        let muted = theme.muted_foreground;
        let list = self.containers.read(cx).list();
        let mut volumes: Vec<String> = list
            .volumes()
            .iter()
            .filter(|volume| !volume.anonymous)
            .map(|volume| volume.name.clone())
            .collect();
        volumes.sort();
        let local = self.engine_is_local(cx);
        let add = Button::new("add-mount")
            .on_click(cx.listener(|this, _, window, cx| this.add_mount(window, cx)));
        let rows = self.mounts.iter().zip(&checked.mounts).map(|(row, check)| {
            let id = row.id;
            // What the source is, or why it will not do.
            let note = match check {
                Err(problem) => Self::problem_line(Some(problem.clone()), cx),
                Ok(Some(mount)) => Some(div().text_sm().text_color(muted).child(
                    match &mount.source {
                        MountSource::Folder(_) if local => "A folder on this machine.".to_owned(),
                        MountSource::Folder(_) => "A folder on Docker's machine.".to_owned(),
                        MountSource::Volume(name) if volumes.contains(name) => {
                            "An existing volume.".to_owned()
                        }
                        MountSource::Volume(_) => {
                            "A new volume: Docker creates it, empty.".to_owned()
                        }
                    },
                )),
                Ok(None) => None,
            };
            let kind = row.kind;
            let switch = ButtonGroup::new(("mount-kind", id))
                .outline()
                .small()
                .child(
                    Button::new("volume")
                        .label("Volume")
                        .selected(kind == MountKind::Volume),
                )
                .child(
                    Button::new("folder")
                        .label("Folder")
                        .selected(kind == MountKind::Folder),
                )
                .on_click(cx.listener(move |this, selected: &Vec<usize>, window, cx| {
                    let kind = match selected.first() {
                        Some(1) => MountKind::Folder,
                        _ => MountKind::Volume,
                    };
                    if let Some(row) = this.mounts.iter_mut().find(|row| row.id == id) {
                        row.kind = kind;
                        let source = row.source().clone();
                        source.update(cx, |input, cx| input.focus(window, cx));
                        cx.notify();
                    }
                }));
            let pick_volume = (kind == MountKind::Volume && !volumes.is_empty()).then(|| {
                let volumes = volumes.clone();
                let form = cx.entity().downgrade();
                Button::new(("pick-volume", id))
                    .outline()
                    .small()
                    .icon(IconName::ChevronDown)
                    .tooltip("Existing volumes")
                    .dropdown_menu(move |menu, _, _| {
                        volumes
                            .iter()
                            .fold(menu.scrollable(true).max_h(px(320.)), |menu, name| {
                                let (form, name) = (form.clone(), name.clone());
                                menu.item(PopupMenuItem::new(name.clone()).on_click(
                                    move |_, window, cx| {
                                        let _ = form.update(cx, |this, cx| {
                                            if let Some(row) =
                                                this.mounts.iter().find(|row| row.id == id)
                                            {
                                                row.volume.update(cx, |input, cx| {
                                                    input.set_value(name.clone(), window, cx)
                                                });
                                            }
                                        });
                                    },
                                ))
                            })
                    })
            });
            let pick_folder = (kind == MountKind::Folder && local).then(|| {
                Button::new(("pick-folder", id))
                    .outline()
                    .small()
                    .icon(IconName::FolderOpen)
                    .tooltip("Choose a folder")
                    .on_click(
                        cx.listener(move |this, _, window, cx| this.pick_folder(id, window, cx)),
                    )
            });
            v_flex()
                .gap_1()
                .child(
                    h_flex()
                        .gap_2()
                        .child(switch)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(Input::new(row.source()).small()),
                        )
                        .children(pick_volume)
                        .children(pick_folder)
                        .child(div().text_color(muted).child("→"))
                        .child(div().w(px(170.)).child(Input::new(&row.target).small()))
                        .child(
                            Checkbox::new(("read-only", id))
                                .label("Read-only")
                                .checked(row.read_only)
                                .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                    if let Some(row) = this.mounts.iter_mut().find(|r| r.id == id) {
                                        row.read_only = *checked;
                                        cx.notify();
                                    }
                                })),
                        )
                        .child(
                            Self::remove_button(("remove-mount", id)).on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.mounts.retain(|row| row.id != id);
                                    cx.notify();
                                },
                            )),
                        ),
                )
                .children(note)
        });
        v_flex()
            .gap_2()
            .child(Self::section("Volumes and folders", Some(("Add", add))))
            .children(rows)
            .when(self.mounts.is_empty(), |section| {
                section.child(
                    div()
                        .text_sm()
                        .text_color(muted)
                        .child("A volume or a folder, and where it appears in the container."),
                )
            })
    }

    fn render_env(&self, checked: &Checked, cx: &mut Context<Self>) -> Div {
        let muted = cx.theme().muted_foreground;
        let add = Button::new("add-env")
            .on_click(cx.listener(|this, _, window, cx| this.add_env(window, cx)));
        let rows = self.env.iter().zip(&checked.env).map(|(row, check)| {
            let id = row.id;
            v_flex()
                .gap_1()
                .child(
                    h_flex()
                        .gap_2()
                        .child(div().w(px(220.)).child(Input::new(&row.key).small()))
                        .child(div().text_color(muted).child("="))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(Input::new(&row.value).small()),
                        )
                        .child(
                            Self::remove_button(("remove-env", id)).on_click(cx.listener(
                                move |this, _, _, cx| {
                                    this.env.retain(|row| row.id != id);
                                    cx.notify();
                                },
                            )),
                        ),
                )
                .children(Self::problem_line(check.clone().err(), cx))
        });
        // The image's own, for reference: a variable set here replaces one
        // of the same name.
        let from_image = match &self.lookup {
            Lookup::Local(defaults) if !defaults.env.is_empty() => Some(
                v_flex()
                    .gap_1()
                    .text_sm()
                    .text_color(muted)
                    .child("From the image; a variable of the same name replaces one:")
                    .children(defaults.env.iter().map(|(key, value)| {
                        div()
                            .font_family(MONO_FONT)
                            .text_xs()
                            .truncate()
                            .child(format!("{key}={value}"))
                    })),
            ),
            _ => None,
        };
        v_flex()
            .gap_2()
            .child(Self::section(
                "Environment variables",
                Some(("Add variable", add)),
            ))
            .children(rows)
            .children(from_image)
    }

    fn render_settings(&self, checked: &Checked, cx: &mut Context<Self>) -> Div {
        let creating = self.submit.is_creating();
        let image_command = match &self.lookup {
            Lookup::Local(defaults) => {
                let command = join_command(&defaults.command);
                let entrypoint = join_command(&defaults.entrypoint);
                Some(match (command.is_empty(), entrypoint.is_empty()) {
                    (_, true) if !command.is_empty() => {
                        format!("Optional. Replaces the image's: {command}")
                    }
                    (true, false) => {
                        format!("Optional. Passed to the image's entrypoint: {entrypoint}")
                    }
                    (false, false) => format!(
                        "Optional. Replaces the image's {command}, passed to its entrypoint \
                         {entrypoint}"
                    ),
                    _ => "Optional.".to_owned(),
                })
            }
            _ => None,
        };
        let command_note = match (&checked.command, image_command) {
            (Err(problem), _) => Note::Problem(problem.clone()),
            (Ok(_), Some(hint)) => Note::Hint(hint.into()),
            (Ok(_), None) => Note::Hint("Optional. Replaces the image's command.".into()),
        };
        v_flex()
            .gap_4()
            .child(
                h_flex()
                    .items_start()
                    .gap_4()
                    .child(
                        field(
                            "Network",
                            Select::new(&self.network)
                                .small()
                                .search_placeholder("Search networks")
                                .disabled(creating),
                            Note::Hint("Docker's default is bridge.".into()),
                            cx,
                        )
                        .flex_1()
                        .min_w_0(),
                    )
                    .child(
                        field(
                            "Restart",
                            Select::new(&self.restart).small().disabled(creating),
                            Note::Hint("When the container stops, or Docker restarts.".into()),
                            cx,
                        )
                        .flex_1()
                        .min_w_0(),
                    ),
            )
            .child(field(
                "Command",
                Input::new(&self.command).disabled(creating),
                command_note,
                cx,
            ))
            .child(self.render_interactive(cx))
    }

    /// The switch for `docker run -it`. Without it, a container whose
    /// command is a shell, such as alpine's, exits at once: the hint says
    /// so when that is about to happen.
    fn render_interactive(&self, cx: &mut Context<Self>) -> Div {
        let theme = cx.theme();
        let image_shell = match &self.lookup {
            Lookup::Local(defaults) if defaults.entrypoint.is_empty() => {
                is_bare_shell(&defaults.command)
            }
            _ => false,
        };
        let typed_shell = split_command(&Self::text(&self.command, cx))
            .is_ok_and(|command| is_bare_shell(&command));
        let typed = !Self::text(&self.command, cx).is_empty();
        let shell = typed_shell || (!typed && image_shell);
        let (hint, color) = if shell && !self.interactive {
            (
                "Its command is a shell, which exits at once without this.",
                theme.warning,
            )
        } else {
            (
                "As docker run -it: for a shell, or a program that waits for input.",
                theme.muted_foreground,
            )
        };
        v_flex()
            .gap_1p5()
            .child(
                Switch::new("interactive")
                    .checked(self.interactive)
                    .disabled(self.submit.is_creating())
                    .label("Keep input open with a terminal")
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        this.interactive = *checked;
                        cx.notify();
                    })),
            )
            .child(div().text_sm().text_color(color).child(hint))
    }

    /// The engine's error, the pull's progress, and the buttons.
    fn render_footer(&self, form: &Entity<Self>, cx: &App) -> Div {
        let checked = self.check(cx);
        let ready = checked
            .container(self.network(cx), self.restart(cx), self.interactive)
            .is_some();
        let creating = self.submit.is_creating();
        let muted = cx.theme().muted_foreground;
        let progress = self.pulling.as_ref().map(|progress| {
            let mut parts = vec![format!("Pulling {}", Self::text(&self.image, cx))];
            if progress.total > 0 {
                parts.push(format!(
                    "{} of {}",
                    bytes(progress.downloaded as f64),
                    bytes(progress.total as f64)
                ));
            }
            v_flex()
                .gap_1p5()
                .child(
                    Progress::new("run-pull")
                        .loading(progress.total == 0 && progress.layers == 0)
                        .value(progress.fraction() * 100.),
                )
                .child(div().text_sm().text_color(muted).child(parts.join(" · ")))
        });
        let label = match (&self.lookup, creating, &self.pulling) {
            (_, true, Some(_)) => "Pulling…",
            (_, true, None) => "Starting…",
            (Lookup::Missing, false, _) => "Pull and run",
            _ => "Run",
        };
        let run = {
            let form = form.clone();
            move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                form.update(cx, |form, cx| form.run(window, cx));
            }
        };
        v_flex()
            .gap_3()
            .children(failure(&self.submit, cx))
            .children(progress)
            .child(
                h_flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("cancel-run")
                            .outline()
                            .label("Cancel")
                            .on_click(|_, window, cx| window.close_dialog(cx)),
                    )
                    .child(
                        Button::new("run")
                            .primary()
                            .icon(IconName::Play)
                            .label(label)
                            .loading(creating)
                            .disabled(creating || !ready)
                            .when(!creating && ready, |button| button.on_click(run)),
                    ),
            )
    }
}

impl Render for RunContainerForm {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let checked = self.check(cx);
        v_flex()
            .gap_6()
            .pb_2()
            .child(self.render_image(&checked, cx))
            .child(self.render_ports(&checked, cx))
            .child(self.render_mounts(&checked, cx))
            .child(self.render_env(&checked, cx))
            .child(self.render_settings(&checked, cx))
    }
}

/// Open the dialog, with `image` filled in when given. `on_started` runs
/// once the container has started and the dialog has closed.
pub fn open(
    containers: Entity<ContainersState>,
    image: Option<String>,
    window: &mut Window,
    cx: &mut App,
    on_started: impl Fn(&ContainerStarted, &mut Window, &mut App) + 'static,
) {
    let has_image = image.is_some();
    let form = cx.new(|cx| RunContainerForm::new(containers, image, window, cx));
    window
        .subscribe(&form, cx, move |_, event, window, cx| {
            on_started(event, window, cx)
        })
        .detach();
    window.open_dialog(cx, {
        let form = form.clone();
        move |dialog, _, cx| {
            let footer = form.read(cx).render_footer(&form, cx);
            dialog
                .title("Run a container")
                .width(px(760.))
                .child(form.clone())
                .footer(footer)
        }
    });
    // After opening: the dialog takes the focus as it opens.
    let first = {
        let form = form.read(cx);
        if has_image {
            form.name.clone()
        } else {
            form.image.clone()
        }
    };
    first.update(cx, |input, cx| input.focus(window, cx));
}

#[cfg(test)]
mod tests {
    use super::port;

    #[test]
    fn reads_ports() {
        assert_eq!(port("8080", false), Ok(8080));
        assert_eq!(port("0", true), Ok(0));
        assert!(port("0", false).is_err());
        assert!(port("65536", true).is_err());
        assert!(port("http", false).is_err());
        assert!(port("-1", true).unwrap_err().contains("0 for any"));
    }
}
