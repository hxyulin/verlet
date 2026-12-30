//! The page around a browser build. It shows the file choosers and stores
//! files, on a website in the browser and in an editor through its extension.
use crate::disk;
use js_sys::{Array, Promise, Uint8Array};
use rxui::{Cx, Task, ThemeMode};
use std::{
    cell::{Cell, RefCell},
    fmt,
    future::{Future, poll_fn},
    path::{Component, Path, PathBuf},
    pin::pin,
    rc::Rc,
    sync::{Arc, atomic::AtomicBool},
    task::Poll,
};
use tokio::sync::{Notify, mpsc, oneshot};
use verlet_client::{Client, Incoming, Link};
use verlet_core::build::{Done, Job};
use verlet_inspect::{Carrier, Server};
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;

#[wasm_bindgen]
extern "C" {
    /// What the page does for the workbench. Every path is absolute and uses
    /// `/`. The page chooses it and must keep it for as long as it is open.
    pub type Host;

    /// Ask for a file to open. An empty list of extensions allows any file.
    /// Resolves to `{ path, bytes }`, or to null if the user cancelled.
    #[wasm_bindgen(method, catch)]
    fn pick(this: &Host, title: &str, extensions: Array) -> Result<Promise, JsValue>;

    /// Ask where to save. Resolves to `{ path, exists }`, or to null.
    #[wasm_bindgen(method, catch, js_name = pickSave)]
    fn pick_save(
        this: &Host,
        title: &str,
        name: &str,
        extensions: Array,
    ) -> Result<Promise, JsValue>;

    /// Read a file without asking. Resolves to its bytes, or to null if the
    /// page has no such file or may not read it.
    #[wasm_bindgen(method, catch)]
    fn read(this: &Host, path: &str) -> Result<Promise, JsValue>;

    /// Save a file. Rejects if it changed since the page last read or wrote it.
    #[wasm_bindgen(method, catch)]
    fn write(this: &Host, path: &str, bytes: Uint8Array) -> Result<Promise, JsValue>;

    /// Open a connection to the Verlet service, or to a gateway of one. The
    /// page calls `receive` with each message and `closed` once, at the end, with
    /// the reason if it knows one.
    /// Resolves to a [`Port`], or to null if the page reaches no service. The
    /// page calls neither function after [`Port::close`].
    #[wasm_bindgen(method, catch)]
    fn connect(
        this: &Host,
        receive: &Closure<dyn FnMut(Uint8Array)>,
        closed: &Closure<dyn FnMut(Option<String>)>,
    ) -> Result<Promise, JsValue>;

    /// Whether `connect` reaches a service that opens serial ports in this
    /// browser, and nothing else.
    #[wasm_bindgen(method, getter)]
    fn serial(this: &Host) -> bool;

    /// Ask which serial port this page may use. Resolves to a name for the
    /// service, or to null if the user cancelled.
    #[wasm_bindgen(method, catch, js_name = choosePort)]
    fn choose_port(this: &Host) -> Result<Promise, JsValue>;

    /// Ask for a folder. Resolves to its path, or to null.
    #[wasm_bindgen(method, catch, js_name = pickFolder)]
    fn pick_folder(this: &Host, title: &str) -> Result<Promise, JsValue>;

    /// Whether an editor holds the page. Its helper, on the machine of the
    /// files, runs builds and lets local programs reach the page.
    #[wasm_bindgen(method, getter)]
    fn editor(this: &Host) -> bool;

    /// Show one line of a source file that the firmware was built from.
    #[wasm_bindgen(method, catch, js_name = showSource)]
    fn show_source(this: &Host, path: &str, line: u32) -> Result<(), JsValue>;

    /// Listen for local programs that ask for the open views. As `connect`,
    /// but the messages are those of `verlet_inspect::relay`.
    #[wasm_bindgen(method, catch)]
    fn share(
        this: &Host,
        receive: &Closure<dyn FnMut(Uint8Array)>,
        closed: &Closure<dyn FnMut(Option<String>)>,
    ) -> Result<Promise, JsValue>;

    /// Run one build job. Both sides are JSON, see `verlet_core::build::Job`.
    /// The page may then read the ELF that the job built.
    #[wasm_bindgen(method, catch, js_name = runBuild)]
    fn run_build(this: &Host, job: &str) -> Result<Promise, JsValue>;

    /// Cancel the job that runs.
    #[wasm_bindgen(method, catch, js_name = stopBuild)]
    fn stop_build(this: &Host) -> Result<(), JsValue>;

    /// Open a link outside the workbench.
    #[wasm_bindgen(method, catch, js_name = openUrl)]
    fn open_url(this: &Host, url: &str) -> Result<(), JsValue>;

    /// One connection, `{ send(bytes), close() }`. Each call carries one whole
    /// `verlet.session.v1` message.
    type Port;
    #[wasm_bindgen(method, catch)]
    fn send(this: &Port, message: Uint8Array) -> Result<(), JsValue>;
    #[wasm_bindgen(method)]
    fn close(this: &Port);

    type Picked;
    #[wasm_bindgen(method, getter)]
    fn path(this: &Picked) -> String;
    #[wasm_bindgen(method, getter)]
    fn bytes(this: &Picked) -> Uint8Array;
    /// Whether the user chose a file that is already there.
    #[wasm_bindgen(method, getter)]
    fn exists(this: &Picked) -> bool;
}

thread_local! {
    static EDITOR_THEME: Cell<ThemeMode> = const { Cell::new(ThemeMode::System) };
}

/// The theme for users who choose the system's. An editor sets its own.
pub fn system_theme() -> ThemeMode {
    EDITOR_THEME.get()
}

pub(crate) fn set_system_theme(mode: ThemeMode) {
    EDITOR_THEME.set(mode);
}

/// Related files that opening one document may read.
const RELATED: usize = 64;

struct Page {
    host: Rc<Host>,
    saves: mpsc::UnboundedSender<(PathBuf, Vec<u8>)>,
}

thread_local! {
    static PAGE: RefCell<Option<Page>> = const { RefCell::new(None) };
}

/// Use this page for every dialog and file. `failed` hears of a save that the
/// page could not finish.
pub(crate) fn install(host: Host, failed: impl Fn(String) + 'static) {
    let host = Rc::new(host);
    let (saves, mut queue) = mpsc::unbounded_channel::<(PathBuf, Vec<u8>)>();
    let writer = Rc::clone(&host);
    // One at a time, so the last save of a file is the one that stays.
    wasm_bindgen_futures::spawn_local(async move {
        while let Some((path, bytes)) = queue.recv().await {
            let name = path.to_string_lossy().into_owned();
            let write = writer.write(&name, Uint8Array::from(bytes.as_slice()));
            if let Err(error) = settle(write).await {
                failed(format!("Cannot save {name}. {error}"));
            }
        }
    });
    PAGE.with_borrow_mut(|page| *page = Some(Page { host, saves }));
}

fn host() -> Result<Rc<Host>, DialogError> {
    PAGE.with_borrow(|page| page.as_ref().map(|page| Rc::clone(&page.host)))
        .ok_or_else(|| DialogError("The page offers no files".into()))
}

pub(crate) fn save(path: PathBuf, bytes: Vec<u8>) {
    PAGE.with_borrow(|page| {
        if let Some(page) = page {
            let _ = page.saves.send((path, bytes));
        }
    });
}

async fn settle(promise: Result<Promise, JsValue>) -> Result<JsValue, DialogError> {
    Ok(JsFuture::from(promise?).await?)
}

/// How far a connection has come.
enum Line {
    /// The first message answers the handshake.
    Greeting(oneshot::Sender<Vec<u8>>),
    Open(Rc<Incoming>),
    Closed,
}

/// A new connection to the service that the page reaches.
pub(crate) async fn connect() -> Result<Option<Client>, String> {
    // The page's objects stay on this task, so that callers can be `Send`.
    let (answer, client) = oneshot::channel();
    wasm_bindgen_futures::spawn_local(carry(answer));
    client
        .await
        .map_err(|_| "The connection closed".to_owned())?
}

/// Carry messages between the page and one client until either closes.
async fn carry(answer: oneshot::Sender<Result<Option<Client>, String>>) {
    let (greeting, welcome) = oneshot::channel();
    let line = Rc::new(RefCell::new(Line::Greeting(greeting)));
    let ended = Rc::new(Notify::new());
    let receive = Closure::new({
        let (line, ended) = (Rc::clone(&line), Rc::clone(&ended));
        move |message: Uint8Array| {
            let mut line = line.borrow_mut();
            let bytes = message.to_vec();
            let failed = match &*line {
                Line::Open(incoming) => incoming.receive(&bytes).is_err(),
                Line::Closed => false,
                Line::Greeting(_) => match std::mem::replace(&mut *line, Line::Closed) {
                    Line::Greeting(greeting) => greeting.send(bytes).is_err(),
                    _ => unreachable!("matched above"),
                },
            };
            if failed {
                *line = Line::Closed;
                ended.notify_one();
            }
        }
    });
    let reason = Rc::new(RefCell::new(None));
    let closed = Closure::new({
        let (line, ended, reason) = (Rc::clone(&line), Rc::clone(&ended), Rc::clone(&reason));
        move |why: Option<String>| {
            *reason.borrow_mut() = why;
            *line.borrow_mut() = Line::Closed;
            ended.notify_one();
        }
    });
    let port = match host() {
        Ok(host) => settle(host.connect(&receive, &closed)).await,
        Err(error) => Err(error),
    };
    let port = match port {
        Ok(port) if port.is_null() || port.is_undefined() => {
            let _ = answer.send(Ok(None));
            return;
        }
        Ok(port) => port.unchecked_into::<Port>(),
        Err(error) => {
            let _ = answer.send(Err(error.to_string()));
            return;
        }
    };
    let send = |bytes: &[u8]| port.send(Uint8Array::from(bytes)).is_ok();
    let hello = verlet_client::hello(concat!("verlet-web ", env!("CARGO_PKG_VERSION")));
    let lost = |_| {
        let reason = reason.borrow_mut().take();
        reason.unwrap_or_else(|| "The connection closed".to_owned())
    };
    let greeted = async {
        if !send(&hello) {
            return Err(lost(()));
        }
        let welcome = welcome.await.map_err(|_| lost(()))?;
        verlet_client::connect(&welcome).map_err(|e| e.to_string())
    };
    match greeted.await {
        Err(error) => {
            let _ = answer.send(Err(error));
        }
        Ok((
            client,
            Link {
                incoming,
                mut outgoing,
            },
        )) => {
            let incoming = Rc::new(incoming);
            *line.borrow_mut() = Line::Open(Rc::clone(&incoming));
            let _ = answer.send(Ok(Some(client)));
            let mut ended = pin!(ended.notified());
            let mut left = pin!(incoming.disconnected());
            loop {
                let mut next = pin!(outgoing.next());
                let message = poll_fn(|cx| {
                    if ended.as_mut().poll(cx).is_ready() || left.as_mut().poll(cx).is_ready() {
                        return Poll::Ready(None);
                    }
                    next.as_mut().poll(cx)
                });
                match message.await {
                    Some(bytes) if send(&bytes) => {}
                    _ => break,
                }
            }
        }
    }
    // Calls that still wait fail here.
    *line.borrow_mut() = Line::Closed;
    port.close();
}

/// Read a file through the page, so that [`disk`] has it as it is now. A
/// website cannot look again at a file that it was given, and keeps it.
pub(crate) async fn load(path: &Path) -> bool {
    let Ok(host) = host() else { return false };
    let read = settle(host.read(&path.to_string_lossy())).await;
    let Some(bytes) = read.ok().and_then(|v| v.dyn_into::<Uint8Array>().ok()) else {
        if host.editor() {
            disk::remove(path);
        }
        return false;
    };
    disk::insert(path.to_owned(), bytes.to_vec());
    true
}

/// As [`load`], for a task that is `Send`.
pub(crate) fn fetch(path: PathBuf) -> impl Future<Output = bool> + Send {
    let (done, loaded) = oneshot::channel();
    wasm_bindgen_futures::spawn_local(async move {
        let _ = done.send(load(&path).await);
    });
    async { loaded.await.unwrap_or(false) }
}

/// Keep a file from the page, and the files that a document names beside it.
pub(crate) async fn adopt(path: PathBuf, bytes: Vec<u8>) -> Result<PathBuf, DialogError> {
    let path = disk::canonicalize(path).map_err(|e| DialogError(e.to_string()))?;
    let related = std::str::from_utf8(&bytes)
        .ok()
        .filter(|_| path.extension().is_some_and(|e| e == "toml"))
        .and_then(|text| text.parse::<toml::Table>().ok())
        .map(|document| related(&toml::Value::Table(document)))
        .unwrap_or_default();
    let folder = path.parent().unwrap_or(Path::new("/")).to_owned();
    disk::insert(path.clone(), bytes);
    for name in related {
        load(&folder.join(name)).await;
    }
    Ok(path)
}

/// Relative paths in a document. A string that names no file costs one read
/// that finds nothing.
fn related(value: &toml::Value) -> Vec<String> {
    let mut found = Vec::new();
    let mut open = vec![value];
    while let Some(value) = open.pop() {
        match value {
            toml::Value::Table(t) => open.extend(t.values()),
            toml::Value::Array(a) => open.extend(a),
            toml::Value::String(s) if found.len() < RELATED && file_name(s) => {
                found.push(s.clone());
            }
            _ => {}
        }
    }
    found
}

fn file_name(text: &str) -> bool {
    let path = Path::new(text);
    let ends = ["mcap", "toml", "elf"];
    path.extension()
        .is_some_and(|e| ends.iter().any(|end| e.eq_ignore_ascii_case(end)))
        && path
            .components()
            .all(|c| matches!(c, Component::Normal(_) | Component::CurDir))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DialogError(String);

impl fmt::Display for DialogError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl From<JsValue> for DialogError {
    fn from(error: JsValue) -> Self {
        let text = error
            .dyn_ref::<js_sys::Error>()
            .map(|e| String::from(e.message()))
            .or_else(|| error.as_string());
        Self(text.unwrap_or_else(|| "The page reported no reason".into()))
    }
}

pub type DialogTask = rxui::Task;
type Picks = Result<Option<PathBuf>, DialogError>;

pub enum CloseResponse {
    Close,
    KeepOpen,
}

pub enum FileDropEvent {
    Hovered,
    Cancelled,
    Dropped(PathBuf),
}

/// The parts of a native file dialog that a page can offer.
#[derive(Default)]
pub struct FileDialog {
    title: String,
    name: String,
    extensions: Vec<String>,
}

impl FileDialog {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn title(mut self, title: impl Into<String>) -> Self {
        self.title = title.into();
        self
    }

    /// The page decides where to start.
    pub fn folder(self, _: impl Into<PathBuf>) -> Self {
        self
    }

    pub fn file_name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }

    pub fn filter(
        mut self,
        _: impl Into<String>,
        extensions: impl IntoIterator<Item = impl Into<String>>,
    ) -> Self {
        self.extensions
            .extend(extensions.into_iter().map(Into::into));
        self
    }

    fn allowed(&self) -> Array {
        self.extensions.iter().map(JsValue::from).collect()
    }
}

fn deliver<T: 'static>(
    cx: &mut Cx<'_, T>,
    work: impl Future<Output = Picks> + 'static,
    done: impl FnOnce(&mut T, Picks, &mut Cx<'_, T>) + 'static,
) -> DialogTask {
    cx.spawn_local(work, move |view, result, cx| {
        cx.notify();
        let result = result.unwrap_or_else(|e| Err(DialogError(e.to_string())));
        done(view, result, cx);
    })
}

// A browser opens a chooser only right after a click, so each call reaches the
// page before it returns.
pub fn pick_file<T: 'static>(
    cx: &mut Cx<'_, T>,
    dialog: FileDialog,
    done: impl FnOnce(&mut T, Picks, &mut Cx<'_, T>) + 'static,
) -> Result<DialogTask, DialogError> {
    let asked = host()?.pick(&dialog.title, dialog.allowed());
    let work = async move {
        let picked = settle(asked).await?;
        if picked.is_null() || picked.is_undefined() {
            return Ok(None);
        }
        let picked: Picked = picked.unchecked_into();
        adopt(picked.path().into(), picked.bytes().to_vec())
            .await
            .map(Some)
    };
    Ok(deliver(cx, work, done))
}

/// Whether the page opens serial ports itself. It then reaches no debug probe
/// and no session of another program.
pub fn opens_ports() -> bool {
    host().is_ok_and(|host| host.serial())
}

/// Ask for a serial port. The result is its name.
pub fn choose_port<T: 'static>(
    cx: &mut Cx<'_, T>,
    done: impl FnOnce(&mut T, Picks, &mut Cx<'_, T>) + 'static,
) -> Result<DialogTask, DialogError> {
    let asked = host()?.choose_port();
    let work = async move { Ok(settle(asked).await?.as_string().map(PathBuf::from)) };
    Ok(deliver(cx, work, done))
}

pub fn pick_folder<T: 'static>(
    cx: &mut Cx<'_, T>,
    dialog: FileDialog,
    done: impl FnOnce(&mut T, Picks, &mut Cx<'_, T>) + 'static,
) -> Result<DialogTask, DialogError> {
    let asked = host()?.pick_folder(&dialog.title);
    let work = async move { Ok(settle(asked).await?.as_string().map(PathBuf::from)) };
    Ok(deliver(cx, work, done))
}

/// Whether the page can build firmware.
pub fn builds() -> bool {
    host().is_ok_and(|host| host.editor())
}

/// Whether the page has an editor beside it.
pub fn shows_source() -> bool {
    builds()
}

pub fn show_source(path: &str, line: u32) {
    if let Ok(host) = host() {
        let _ = host.show_source(path, line);
    }
}

/// Whether local programs can reach the page.
pub fn shares() -> bool {
    builds()
}

/// Let the programs of this user ask for the open views, through the page.
pub fn share(wake: impl Fn() + Send + Sync + 'static) -> Result<Server, DialogError> {
    host()?;
    let (server, carrier) = Server::carried(wake);
    wasm_bindgen_futures::spawn_local(relay(carrier));
    Ok(server)
}

/// Carry requests from the page until sharing is off.
async fn relay(mut carrier: Carrier) {
    let (inbox, mut requests) = mpsc::unbounded_channel::<Vec<u8>>();
    let receive = Closure::new(move |message: Uint8Array| {
        let _ = inbox.send(message.to_vec());
    });
    let ended = carrier.clone();
    let closed = Closure::new(move |why: Option<String>| {
        ended.fail(why.unwrap_or_else(|| "The connection closed".into()));
    });
    let port = match host() {
        Ok(host) => settle(host.share(&receive, &closed)).await,
        Err(error) => Err(error),
    };
    let port = match port {
        Ok(port) => Rc::new(port.unchecked_into::<Port>()),
        Err(error) => return carrier.fail(error.to_string()),
    };
    let answers = carrier.clone();
    let mut work = pin!(async {
        while let Some(message) = requests.recv().await {
            let Some((number, request)) = message.split_first_chunk::<4>() else {
                continue;
            };
            let (number, request) = (*number, request.to_vec());
            let (port, answers) = (Rc::clone(&port), answers.clone());
            // One slow answer must not delay the next.
            wasm_bindgen_futures::spawn_local(async move {
                if let Some(reply) = answers.answer(&request).await {
                    let message = [number.as_slice(), &reply].concat();
                    let _ = port.send(Uint8Array::from(message.as_slice()));
                }
            });
        }
    });
    let mut ended = pin!(carrier.ended());
    poll_fn(|cx| {
        if work.as_mut().poll(cx).is_ready() {
            return Poll::Ready(());
        }
        ended.as_mut().poll(cx)
    })
    .await;
    port.close();
}

/// The page starts its folder chooser where it likes.
pub fn last_project() -> Option<PathBuf> {
    None
}

/// Run the tools of a project through the page.
pub fn run_build<T: 'static, R: Send + 'static>(
    cx: &mut Cx<'_, T>,
    job: Job,
    _: Arc<AtomicBool>,
    finish: impl FnOnce(Done) -> R + Send + 'static,
    done: impl FnOnce(&mut T, Result<R, String>, &mut Cx<'_, T>) + 'static,
) -> Task {
    let (answer, built) = oneshot::channel();
    wasm_bindgen_futures::spawn_local(async move {
        let _ = answer.send(build(job).await.unwrap_or_else(Done::Failed));
    });
    cx.spawn(async { built.await.map(finish) }, |app, result, cx| {
        cx.notify();
        let result = result.map_err(|e| e.to_string());
        done(app, result.and_then(|r| r.map_err(|e| e.to_string())), cx);
    })
}

async fn build(job: Job) -> Result<Done, String> {
    let host = host().map_err(|e| e.to_string())?;
    let job = serde_json::to_string(&job).map_err(|e| e.to_string())?;
    let answer = settle(host.run_build(&job))
        .await
        .map_err(|e| e.to_string())?;
    let answer = answer.as_string().unwrap_or_default();
    let mut done = serde_json::from_str(&answer).map_err(|e| format!("Unknown answer: {e}"))?;
    if let Done::Built(built) = &mut done {
        if !load(&built.path).await {
            return Err(format!("Cannot read {}", built.path.display()));
        }
        built.bytes = disk::read(&built.path).map_err(|e| e.to_string())?;
    }
    Ok(done)
}

pub fn stop_build() {
    if let Ok(host) = host() {
        let _ = host.stop_build();
    }
}

pub fn save_file<T: 'static>(
    cx: &mut Cx<'_, T>,
    dialog: FileDialog,
    done: impl FnOnce(&mut T, Picks, &mut Cx<'_, T>) + 'static,
) -> Result<DialogTask, DialogError> {
    let asked = host()?.pick_save(&dialog.title, &dialog.name, dialog.allowed());
    let work = async move {
        let answer = settle(asked).await?;
        if answer.is_null() || answer.is_undefined() {
            return Ok(None);
        }
        let picked: Picked = answer.unchecked_into();
        let path = PathBuf::from(picked.path());
        disk::mark(&path, picked.exists());
        Ok(Some(path))
    };
    Ok(deliver(cx, work, done))
}

pub fn open_url<T: 'static>(
    cx: &mut Cx<'_, T>,
    url: String,
    done: impl FnOnce(&mut T, Result<(), DialogError>, &mut Cx<'_, T>) + 'static,
) -> Result<Task, DialogError> {
    host()?.open_url(&url)?;
    Ok(cx.spawn(async {}, |view, _, cx| {
        cx.notify();
        done(view, Ok(()), cx)
    }))
}

pub fn reveal_file<T: 'static>(
    _: &mut Cx<'_, T>,
    _: PathBuf,
    _: impl FnOnce(&mut T, Result<(), DialogError>, &mut Cx<'_, T>) + 'static,
) -> Result<Task, DialogError> {
    Err(DialogError("The page cannot show files".into()))
}

pub fn request_quit<T: 'static>(_: &mut Cx<'_, T>) -> Result<(), DialogError> {
    Err(DialogError("Close this page to leave".into()))
}
