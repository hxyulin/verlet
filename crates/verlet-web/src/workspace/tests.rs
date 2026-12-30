use super::*;
use rxui::{Find, Modifiers, PointerButton, Role};
use std::cell::{Cell, RefCell};
use verlet_ui::layout::{ChartId, Edit, SignalId};

const PI: &[u8] = include_bytes!("../../../../docs/examples/pi-gain-step.mcap");

/// The page's side of a workspace: a clock that the test advances and the
/// requests that the view sent.
struct Page {
    clock: Rc<Cell<f64>>,
    asked: Rc<RefCell<Vec<Request>>>,
}

fn workspace() -> (Workspace, Page) {
    let clock = Rc::new(Cell::new(0.));
    let asked = Rc::new(RefCell::new(Vec::new()));
    let view = Workspace::new(
        {
            let clock = clock.clone();
            move || clock.get()
        },
        {
            let asked = asked.clone();
            move |request| asked.borrow_mut().push(request)
        },
    );
    (view, Page { clock, asked })
}

fn shown(view: &Workspace) -> Vec<Panel> {
    let panels = view.panels().unwrap();
    Panel::ALL
        .into_iter()
        .filter(|p| panels.visible(*p))
        .collect()
}

#[test]
fn playback_advances_on_the_page_clock_and_stops_at_the_end() {
    let (mut view, page) = workspace();
    view.open("pi-gain-step.mcap".into(), PI, PEAK_US).unwrap();
    let duration = view.session().unwrap().transport.duration;
    assert!(duration > 10_000_000);
    assert_eq!((view.position(), view.playing()), (PEAK_US, false));
    // A paused recording ignores the clock.
    page.clock.set(400.);
    assert_eq!(view.position(), PEAK_US);

    view.toggle_play();
    page.clock.set(650.);
    assert_eq!((view.position(), view.playing()), (PEAK_US + 250_000, true));
    // A jump keeps playing from the new position.
    view.seek(1_000_000);
    page.clock.set(750.);
    assert_eq!(view.position(), 1_100_000);
    // A new speed applies from the playhead, not from the start.
    view.session_mut().unwrap().transport.set_speed(0.1, 750.);
    page.clock.set(1_750.);
    assert_eq!(view.position(), 1_200_000);
    view.toggle_play();
    page.clock.set(9_000.);
    assert_eq!((view.position(), view.playing()), (1_200_000, false));

    // A step lands on the neighbouring recorded event.
    let events = view.session().unwrap().replay.tracks.recording.seek(0);
    let after = events.partition_point(|e| e.elapsed_us <= 1_200_000);
    let (before, next) = (events[after - 1].elapsed_us, events[after].elapsed_us);
    view.step(true);
    assert_eq!(view.position(), next);
    view.step(false);
    assert_eq!(view.position(), before);
    view.seek(0);
    view.step(false);
    assert_eq!(view.position(), 0);

    // A measurement holds the playhead where it started, at 0.1×.
    view.seek(1_200_000);
    view.toggle_play();
    page.clock.set(9_100.);
    Host::pause(&mut view);
    page.clock.set(12_000.);
    assert_eq!((view.position(), view.playing()), (1_210_000, false));

    // Playback ends at the last event. Play then starts over.
    view.seek(duration - 1_000);
    view.toggle_play();
    page.clock.set(30_000.);
    assert_eq!((view.position(), view.playing()), (duration, false));
    view.toggle_play();
    assert_eq!((view.position(), view.playing()), (0, true));
    view.nudge(0.5);
    assert_eq!(view.position(), duration / 2);
    view.seek(u64::MAX);
    assert_eq!((view.position(), view.playing()), (duration, false));
    view.step(true);
    assert_eq!(view.position(), duration);
}

#[test]
fn each_recording_opens_a_tab_with_the_panes_it_has_data_for() {
    use Panel::*;
    let (mut view, _) = workspace();
    assert!(view.panels().is_none() && view.charts().is_none());
    view.open("pi-gain-step.mcap".into(), PI, 0).unwrap();
    // Signals alone: the browser, the charts and the watches below them.
    assert_eq!(shown(&view), [Browser, Analysis, Watches]);
    assert!(!view.panels().unwrap().has(Tasks));
    assert!(view.example("tasks"));
    assert_eq!(shown(&view), [Tasks]);
    assert!(view.charts().is_none());
    assert!(view.example("mixed"));
    // Both: the watches wait behind the timeline.
    assert_eq!(shown(&view), [Browser, Analysis, Tasks]);
    assert!(view.panels().unwrap().has(Watches));
    assert_eq!(
        view.tabs(),
        (
            vec!["pi-gain-step.mcap", "tasks.mcap", "tasks-and-watches.mcap"],
            2
        )
    );
    let s = view.session().unwrap();
    assert_eq!(s.tasks.lanes().unwrap().rows.len(), 4);
    assert_eq!(
        counts(&s.replay),
        "1 stream   ·   51 events   ·   8138 task records from bench"
    );
    assert_eq!(diagnostic(&s.replay), None);
    let board = view.charts().unwrap();
    assert_eq!((board.charts().len(), board.visible(0)), (1, true));

    // An example that is open comes to the front instead of opening twice.
    assert!(view.example("tasks"));
    assert_eq!(view.tabs().1, 1);
    view.open_demo(PI).unwrap();
    assert_eq!((view.tabs().0.len(), view.tabs().1), (4, 3));
    assert_eq!(view.position(), PEAK_US);
    view.open_demo(PI).unwrap();
    assert_eq!(view.tabs().0.len(), 4);
    // A chosen file always opens, even under a name that is open.
    view.open("pi-gain-step.mcap".into(), PI, 0).unwrap();
    assert_eq!((view.tabs().0.len(), view.tabs().1), (5, 4));

    // Each tab keeps its own playhead, charts and layout.
    view.seek(500_000);
    view.select(3);
    assert_eq!(view.position(), PEAK_US);
    view.change_panels(|panels| panels.show(Watches));
    view.select(4);
    assert_eq!(view.position(), 500_000);

    // A small window stacks the panes of every tab in one group. A wide
    // one restores the splits and the tab choices made in them.
    view.resize([600., 700.]);
    assert_eq!(shown(&view), [Analysis]);
    view.change_panels(|panels| panels.show(Browser));
    assert_eq!(shown(&view), [Browser]);
    view.change_panels(Panels::toggle_browser);
    assert_eq!(shown(&view), [Analysis]);
    view.select(2);
    assert_eq!(shown(&view), [Analysis]);
    view.resize([1280., 500.]);
    assert_eq!(shown(&view), [Analysis]);
    view.resize([1280., 800.]);
    assert_eq!(shown(&view), [Browser, Analysis, Tasks]);
    // The browser gives its width to the charts and takes it back.
    view.change_panels(Panels::toggle_browser);
    assert_eq!(shown(&view), [Analysis, Tasks]);
    let room = [1280., 695.];
    assert_eq!(view.panels().unwrap().extent(Analysis, room)[0], 1280.);
    view.change_panels(Panels::toggle_browser);
    assert_eq!(shown(&view), [Browser, Analysis, Tasks]);
    let panels = view.panels().unwrap();
    assert_eq!(panels.extent(Browser, room), [240., 695.]);
    assert_eq!(panels.extent(Analysis, room)[0], 1039.);
    assert_eq!(panels.extent(Tasks, room)[0], 1039.);
    let heights = panels.extent(Analysis, room)[1] + panels.extent(Tasks, room)[1];
    assert!((heights - 694.).abs() < 0.01, "{heights}");

    assert!(!view.example("unknown"));
    assert_eq!(view.tabs().0.len(), 5);
    // Closing a tab brings its neighbour to the front.
    view.close(2);
    assert_eq!((view.tabs().0.len(), view.tabs().1), (4, 2));
    view.close(3);
    assert_eq!(view.tabs().1, 2);
    view.close(0);
    assert_eq!(view.tabs(), (vec!["tasks.mcap", "pi-gain-step.mcap"], 1));
    view.close(7);
    view.close(1);
    view.close(0);
    assert!(!view.is_open());
}

#[test]
fn an_embedded_view_opens_its_recording_without_the_page_around_it() {
    let (view, page) = workspace();
    let mut view = view.embedded();
    view.opening("pi-gain-step.mcap".into());
    view.open("pi-gain-step.mcap".into(), PI, 0).unwrap();
    let mut ui = mount(view, [1280., 800.]);
    let mut clock = std::time::Duration::ZERO;
    frames(&mut ui, &mut clock);
    let has = |key: &'static str| ui.has(Find::key(key));
    for key in ["header", "home", "open", "session-tabs"] {
        assert!(!has(key), "{key}");
    }
    // The transport carries the one header control that still applies.
    for key in ["toggle-browser", "play", "workspace-dock"] {
        assert!(has(key), "{key}");
    }
    assert!(page.asked.borrow().is_empty());
    // The last control stays inside at widths around the fold.
    for width in [500, 719, 786, 839, 840, 1000] {
        let mut view = workspace().0.embedded();
        view.resize([width as f32, 700.]);
        view.open("pi-gain-step.mcap".into(), PI, 0).unwrap();
        let mut ui = mount(view, [width as f32, 700.]);
        frames(&mut ui, &mut clock);
        for child in ui
            .find_all(Find::role(Role::Button).inside(Find::key("transport")))
            .into_iter()
            .chain(ui.find_all(Find::key("speed")))
        {
            let bounds = child.rect;
            assert!(bounds[0] + bounds[2] <= width as f32, "{width}: {bounds:?}");
        }
    }
}

#[test]
fn a_file_that_fails_to_open_keeps_the_recordings_on_display() {
    let (mut view, _) = workspace();
    view.opening("broken.mcap".into());
    assert_eq!(view.opening.as_deref(), Some("broken.mcap"));
    let error = view.open("broken.mcap".into(), &PI[..100], 0).unwrap_err();
    assert!(error.starts_with("Could not open broken.mcap. "), "{error}");
    assert_eq!(view.error(), Some(error.as_str()));
    assert!(!view.is_open() && view.opening.is_none());

    view.open("pi-gain-step.mcap".into(), PI, PEAK_US).unwrap();
    assert_eq!(view.error(), None);
    view.opening("large.mcap".into());
    view.fail("Could not open large.mcap. The viewer opens recordings up to 128 MiB.".into());
    assert!(view.error().unwrap().contains("128 MiB"));
    assert!(view.open("empty.mcap".into(), &[], 0).is_err());
    assert_eq!(view.tabs(), (vec!["pi-gain-step.mcap"], 0));
    assert_eq!(view.position(), PEAK_US);
    // The next file that opens clears the report.
    view.example("tasks");
    assert_eq!(view.error(), None);

    // The viewer keeps a bounded number of decoded recordings.
    while view.tabs().0.len() < MAX_TABS {
        view.open("again.mcap".into(), PI, 0).unwrap();
    }
    let error = view.open("ninth.mcap".into(), PI, 0).unwrap_err();
    assert!(
        error.contains("Close one of the 8 open recordings"),
        "{error}"
    );
    assert_eq!(view.tabs().0.len(), MAX_TABS);
    view.close(0);
    view.open("ninth.mcap".into(), PI, 0).unwrap();
    assert_eq!(view.error(), None);
}

#[test]
fn the_browser_filters_its_tree_and_follows_the_inspected_signal() {
    let (mut view, _) = workspace();
    view.open("pi-gain-step.mcap".into(), PI, PEAK_US).unwrap();
    let tracks = view.session().unwrap().replay.tracks.clone();
    let total = tracks.tracks.len();
    assert!(total >= 4, "{total}");
    let rows = view.session().unwrap().browser.rows();
    // Every field is listed below the stream that carries it.
    assert!(rows > total);
    let speed = tracks
        .tracks
        .iter()
        .position(|t| t.name.ends_with("speed"))
        .unwrap();
    let s = view.session_mut().unwrap();
    s.browser.filter(&tracks, " SPEED ".into());
    let matching = tracks.tracks.iter().filter(|t| t.matches("speed")).count();
    assert!(matching < total);
    assert!(s.browser.rows() > matching && s.browser.rows() < rows);
    s.browser.filter(&tracks, "no such signal".into());
    assert_eq!(s.browser.rows(), 0);
    // A watch row names a signal that the search hides.
    view.change_panels(Panels::toggle_browser);
    view.inspect(speed);
    let s = view.session().unwrap();
    assert_eq!(
        (s.browser.selected(), s.browser.rows()),
        (Some(speed), rows)
    );
    assert!(s.panels.visible(Panel::Browser));

    // The inspector plots the signal on the chart board of this tab.
    let board = view.session_mut().unwrap().board.as_mut().unwrap();
    let before = board.charts().len();
    let other = (0..total).find(|i| !board.visible(*i)).unwrap();
    board.toggle(other);
    assert!(board.visible(other));
    assert_eq!(board.charts().len(), before + 1);
    let chart = board.charts().last().unwrap().id;
    board
        .edit(Edit::Remove(chart, SignalId::Raw(other)))
        .unwrap();
    assert!(!board.visible(other));
    assert!(board.edit(Edit::Close(ChartId(99))).is_ok());
}

/// An uncompressed MCAP file with `streams` records of four fields each, more
/// rows than the browser can show.
fn many_streams(streams: u16) -> Vec<u8> {
    use prost::Message;
    use verlet_core::{Acquisition, ClockSource, Descriptor, Field, ScalarType, Source};
    use verlet_wire::{Body, Frame, describe, pb::Declaration};
    fn text(out: &mut Vec<u8>, bytes: &[u8]) {
        out.extend((bytes.len() as u32).to_le_bytes());
        out.extend(bytes);
    }
    fn record(out: &mut Vec<u8>, op: u8, body: &[u8]) {
        out.push(op);
        out.extend((body.len() as u64).to_le_bytes());
        out.extend(body);
    }
    const MAGIC: &[u8] = b"\x89MCAP0\r\n";
    let mut out = MAGIC.to_vec();
    let mut header = Vec::new();
    text(&mut header, b"verlet.v1");
    text(&mut header, b"");
    record(&mut out, 1, &header);
    let mut schema = 1u16.to_le_bytes().to_vec();
    text(&mut schema, b"verlet.v1.Frame");
    text(&mut schema, b"protobuf");
    text(&mut schema, verlet_wire::DESCRIPTOR);
    record(&mut out, 3, &schema);
    let fields = ["a", "b", "c", "d"]
        .map(|name| Field::new(name, Descriptor::scalar(ScalarType::F32)))
        .to_vec();
    let output = Descriptor::record("Fields", fields);
    for id in 0..streams {
        let name = format!("part{id:02}");
        let mut channel = id.to_le_bytes().to_vec();
        channel.extend(1u16.to_le_bytes());
        text(&mut channel, format!("/verlet/{name}").as_bytes());
        text(&mut channel, b"protobuf");
        text(&mut channel, b"");
        record(&mut out, 4, &channel);
        let start = Body::Start(Box::new(Declaration {
            target: "bench".into(),
            capability: name.clone(),
            path: name,
            binding: "poll".into(),
            acquisition: Acquisition::Poll.to_string(),
            clock: ClockSource::Host.to_string(),
            rate_hz: 100,
            output: Some(describe(&output)),
            source: Source::Memory.to_string(),
            ..Default::default()
        }));
        for body in [start, Body::Finish(Default::default())] {
            let frame = Frame {
                body: Some(body),
                ..Default::default()
            };
            let mut message = id.to_le_bytes().to_vec();
            // The sequence, the log time and the publish time are zero.
            message.extend([0; 20]);
            message.extend(frame.encode_to_vec());
            record(&mut out, 5, &message);
        }
    }
    record(&mut out, 15, &[0; 4]);
    record(&mut out, 2, &[0; 20]);
    out.extend(MAGIC);
    out
}

type Mounted = rxui::TestUi<Workspace, rxui::render::engine::Engine>;
fn mount(view: Workspace, size: [f32; 2]) -> Mounted {
    let mut engine = rxui::render::engine::Engine::new();
    engine.load_font(crate::FONT).unwrap();
    Mounted::with_engine(&Entity::new(view), size, engine)
}

/// Draw frames as the page does, until no frame asks for another.
fn frames(ui: &mut Mounted, clock: &mut std::time::Duration) {
    *clock += std::time::Duration::from_millis(16);
    ui.advance(std::time::Duration::from_millis(16));
    ui.settle();
    assert!(ui.warnings().is_empty(), "{:?}", ui.warnings());
}
fn change(ui: &mut Mounted, f: impl FnOnce(&mut Workspace)) {
    ui.update(|v, cx| {
        f(v);
        cx.notify();
    });
}

/// The recording above with `track` in the watch table, without a GPU.
fn mounted(track: usize, clock: &mut std::time::Duration) -> Mounted {
    let (mut view, _) = workspace();
    view.resize([1280., 800.]);
    view.open("parts.mcap".into(), &many_streams(16), 0)
        .unwrap();
    let board = view.session_mut().unwrap().board.as_mut().unwrap();
    if !board.visible(track) {
        board.toggle(track);
    }
    let mut ui = mount(view, [1280., 800.]);
    frames(&mut ui, clock);
    ui
}

/// Match the keyed content to its enclosing virtual tree row.
fn row(ui: &Mounted, key: impl ToString) -> Option<rxui::TestElement> {
    let key = key.to_string();
    let key = if key.starts_with("stream-") {
        key
    } else {
        format!("track-{key}")
    };
    let y = ui.find_all(Find::key(key)).first()?.center()[1];
    ui.find_all(Role::TreeItem)
        .into_iter()
        .find(|r| r.rect[1] <= y && r.rect[1] + r.rect[3] > y)
}
fn assert_revealed(ui: &mut Mounted, track: usize) {
    let node = row(ui, track).unwrap_or_else(|| panic!("the row of track {track} is not mounted"));
    assert!((node.visible[3] - node.rect[3]).abs() < 0.01, "{node:?}");
    assert_eq!(node.selected, Some(true));
    let access = ui.window().start_accessibility("Replay");
    assert!(
        access
            .nodes
            .iter()
            .any(|(_, node)| node.is_selected() == Some(true) && node.level() == Some(2))
    );
    ui.window().stop_accessibility();
    assert_eq!(
        ui.read(|v| v.session().unwrap().browser.selected()),
        Some(track)
    );
}
fn collapse(ui: &mut Mounted, stream: usize) {
    let key = format!("stream-{stream}");
    assert_eq!(row(ui, &key).unwrap().expanded, Some(true));
    ui.double_click(Find::key(&key));
    assert_eq!(row(ui, key).unwrap().expanded, Some(false));
}

const LAST: usize = 63;

#[test]
fn inspecting_a_watch_scrolls_its_row_into_view() {
    let clock = &mut Default::default();
    let mut ui = mounted(LAST, clock);
    // Its branch is expanded, below the rows on display.
    assert_eq!(ui.read(|v| v.session().unwrap().browser.rows()), 80);
    assert!(row(&ui, LAST).is_none());
    ui.click(Find::key(format!("inspect-{LAST}")));
    frames(&mut ui, clock);
    assert_revealed(&mut ui, LAST);
    // The reveal happens once. The user can scroll away from the row.
    let id = row(&ui, LAST).unwrap();
    let b = id.rect;
    ui.window().pointer_moved([b[0] + 5., b[1] + 5.]);
    ui.window().wheel([0., -5000.]);
    ui.settle();
    frames(&mut ui, clock);
    assert!(row(&ui, "stream-0").is_some() && row(&ui, LAST).is_none());
    ui.click(Find::key(format!("inspect-{LAST}")));
    frames(&mut ui, clock);
    assert_revealed(&mut ui, LAST);
    // Hiding and showing the browser does not scroll again.
    change(&mut ui, |v| v.change_panels(Panels::toggle_browser));
    frames(&mut ui, clock);
    change(&mut ui, |v| v.change_panels(Panels::toggle_browser));
    frames(&mut ui, clock);
    assert!(row(&ui, "stream-0").is_some());
}

#[test]
fn inspecting_a_watch_reveals_the_tree_in_a_short_browser_pane() {
    use rxui::controls::{DockNode, SplitPosition};
    let clock = &mut Default::default();
    let mut ui = mounted(LAST, clock);
    change(&mut ui, |v| {
        v.change_panels(|panels| {
            let layout = DockNode::column(
                SplitPosition::Pixels(180.),
                DockNode::tabs(["Browser"]),
                DockNode::column(
                    SplitPosition::Fraction(0.6),
                    DockNode::tabs(["Analysis"]),
                    DockNode::tabs(["Watches"]),
                ),
            );
            panels.apply(&layout.into());
        })
    });
    frames(&mut ui, clock);
    let b = ui.find(Find::key("search-file")).rect;
    ui.window().pointer_moved([b[0] + 5., b[1] + 5.]);
    ui.window().wheel([0., 500.]);
    ui.settle();
    frames(&mut ui, clock);
    assert!(!ui.has(Find::key("search-file")));
    ui.click(Find::key(format!("inspect-{LAST}")));
    frames(&mut ui, clock);
    assert_revealed(&mut ui, LAST);
}

#[test]
fn inspecting_a_watch_expands_only_its_stream_with_the_browser_shown_or_hidden() {
    // Track 5 is a field of stream 1.
    for hidden in [false, true] {
        let clock = &mut Default::default();
        let mut ui = mounted(5, clock);
        for stream in [0, 1, 2] {
            collapse(&mut ui, stream);
            frames(&mut ui, clock);
        }
        assert!(row(&ui, 5).is_none());
        if hidden {
            change(&mut ui, |v| v.change_panels(Panels::toggle_browser));
            frames(&mut ui, clock);
            assert!(!ui.has(Find::key("browser")));
        }
        ui.click(Find::key("inspect-5"));
        frames(&mut ui, clock);
        assert_revealed(&mut ui, 5);
        for (stream, expanded) in [(0, false), (1, true), (2, false), (3, true)] {
            let id = row(&ui, format!("stream-{stream}")).unwrap();
            let node = id;
            assert_eq!(node.expanded, Some(expanded), "stream {stream}");
        }
        assert_eq!(ui.read(|v| v.session().unwrap().browser.rows()), 72);
    }
}

#[test]
fn inspecting_a_watch_mounts_a_hidden_browser_at_a_row_that_the_search_hid() {
    let clock = &mut Default::default();
    let mut ui = mounted(LAST, clock);
    let search = |ui: &mut Mounted, text: &str| {
        change(ui, |v| {
            let s = v.session_mut().unwrap();
            s.browser.filter(&s.replay.tracks, text.into());
        });
    };
    search(&mut ui, "part00");
    frames(&mut ui, clock);
    collapse(&mut ui, 0);
    change(&mut ui, |v| v.change_panels(Panels::toggle_browser));
    frames(&mut ui, clock);
    assert!(!ui.has(Find::key("browser")));
    ui.click(Find::key(format!("inspect-{LAST}")));
    frames(&mut ui, clock);
    assert_revealed(&mut ui, LAST);
    // The search is gone. The branch that was collapsed in it stays so.
    assert_eq!(ui.read(|v| v.session().unwrap().browser.rows()), 76);

    // A search that matches the signal stays.
    search(&mut ui, "part15");
    frames(&mut ui, clock);
    collapse(&mut ui, 15);
    frames(&mut ui, clock);
    assert!(row(&ui, LAST).is_none());
    ui.click(Find::key(format!("inspect-{LAST}")));
    frames(&mut ui, clock);
    assert_revealed(&mut ui, LAST);
    assert_eq!(ui.read(|v| v.session().unwrap().browser.rows()), 5);
}

/// Write RGBA pixels as a PAM image, which needs no encoder.
fn pam(path: &std::path::Path, size: [u32; 2], pixels: &[u8]) {
    let mut out = format!(
        "P7\nWIDTH {}\nHEIGHT {}\nDEPTH 4\nMAXVAL 255\nTUPLTYPE RGB_ALPHA\nENDHDR\n",
        size[0], size[1]
    )
    .into_bytes();
    out.extend_from_slice(pixels);
    std::fs::write(path, out).unwrap();
}

#[path = "../../../../tools/rxui_picture.rs"]
mod picture;
/// Needs a graphics adapter. `VERLET_WEB_FRAMES` names a directory for the
/// rendered frames as PAM images.
#[test]
#[ignore]
fn native_controls_drive_the_docked_shell_on_one_rendered_surface() {
    let (mut view, page) = workspace();
    view.resize([1280., 800.]);
    let mut ui = mount(view, [1280., 800.]);
    ui.window()
        .set_theme(verlet_ui::style::themes().dark().clone());
    ui.settle();
    type T = Mounted;
    let dump = |ui: &mut T, name: &str, size: [u32; 2]| {
        let pixels = ui.picture(1.).pixels;
        assert_eq!(pixels.len(), (size[0] * size[1] * 4) as usize);
        picture::capture(ui, name, size);
        if let Some(dir) = std::env::var_os("VERLET_WEB_FRAMES") {
            let path = std::path::Path::new(&dir).join(format!("{name}.pam"));
            pam(&path, size, &pixels);
        }
    };
    let has = |ui: &mut T, key: &str| ui.has(Find::key(key));
    let press = |ui: &mut T, key: Key| ui.key(key);
    let point = |ui: &mut T, key: &str, x: f32, y: f32| {
        let b = ui.find(Find::key(key)).rect;
        [b[0] + b[2] * x, b[1] + b[3] * y]
    };
    let pointer = |ui: &mut T, position: [f32; 2], down: bool, shift: bool| {
        ui.window().set_modifiers(Modifiers {
            shift,
            ..Default::default()
        });
        ui.window().pointer_moved(position);
        if down {
            ui.window().pointer_pressed(PointerButton::Primary);
        } else {
            ui.window().pointer_released(PointerButton::Primary);
        }
        ui.settle();
    };
    let press_at = |ui: &mut T, key: &str, x: f32| {
        let position = point(ui, key, x, 0.5);
        pointer(ui, position, true, false);
        pointer(ui, position, false, false);
    };
    let resize = |ui: &mut T, size: [u32; 2]| {
        let size = size.map(|n| n as f32);
        ui.resize(size);
        change(ui, |w| w.resize(size));
        ui.settle();
    };

    // The start screen asks the page for a file or the fetched example.
    for key in [
        "header",
        "home",
        "start",
        "open",
        "open-start",
        "example-signals",
        "example-tasks",
        "example-mixed",
    ] {
        assert!(has(&mut ui, key), "{key}");
    }
    assert!(!has(&mut ui, "transport") && !has(&mut ui, "workspace-dock"));
    ui.click(Find::key("open-start"));
    ui.click(Find::key("example-signals"));
    ui.click(Find::key("home"));
    assert_eq!(
        *page.asked.borrow(),
        [Request::Pick, Request::Example, Request::Home]
    );
    // Keys do nothing without a recording.
    press(&mut ui, Key::Char(' '));
    assert!(!ui.read(Workspace::is_open));
    dump(&mut ui, "start", [1280, 800]);

    // The mixed example docks the browser, the charts and the timeline in
    // one tree, above the transport and the status line.
    ui.click(Find::key("example-mixed"));
    ui.settle();
    for key in [
        "session-tabs",
        "file-0",
        "close",
        "toggle-browser",
        "workspace-dock",
        "browser",
        "search-file",
        "track-0",
        "inspector",
        "chart-toolbar",
        "measure",
        "undo-chart",
        "add-chart",
        "chart-1",
        "trace-1-0",
        "swatch-1-0",
        "add-trace-1",
        "menu-1",
        "replay-tasks",
        "task-filter",
        "task-strip-0",
        "task-readout",
        "transport",
        "previous",
        "play",
        "next",
        "time",
        "seek",
        "speed",
        "status",
        "counts",
    ] {
        assert!(has(&mut ui, key), "{key}");
    }
    assert!(!has(&mut ui, "start") && !has(&mut ui, "watches"));
    // The browser keeps its width. The charts sit above the timeline.
    let browser = ui.find(Find::key("browser")).rect;
    let chart = ui.find(Find::key("chart-1")).rect;
    let tasks = ui.find(Find::key("replay-tasks")).rect;
    assert!((browser[2] - 240.).abs() < 1., "{browser:?}");
    assert!(chart[0] > browser[0] + browser[2] && tasks[0] > browser[0] + browser[2]);
    assert!(chart[1] + chart[3] < tasks[1] && tasks[3] > 200.);
    dump(&mut ui, "mixed", [1280, 800]);

    // The removed example button held the focus, so keys reach the root.
    press(&mut ui, Key::Char(' '));
    assert!(ui.read(Workspace::playing));
    page.clock.set(250.);
    ui.advance(std::time::Duration::from_millis(16));
    ui.settle();
    assert_eq!(ui.read(Workspace::position), 250_000);
    // Each frame hands its playhead to the charts and the timeline.
    let reading = ui.read(|v| v.charts().unwrap().reading(0));
    assert!(
        matches!(&reading, Some(verlet_core::WatchEvent::Sample(s)) if s.value.to_string() == "8.96"),
        "{reading:?}"
    );
    assert!(ui.read(|v| v.session().unwrap().tasks.window().span) > 990_000);
    press(&mut ui, Key::Char(' '));
    assert!(!ui.read(Workspace::playing));
    press(&mut ui, Key::Right);
    assert_eq!(ui.read(Workspace::position), 260_000);
    press(&mut ui, Key::Home);
    assert_eq!(ui.read(Workspace::position), 0);

    // The slider seeks, the buttons play and step.
    press_at(&mut ui, "seek", 0.75);
    let at = ui.read(Workspace::position);
    assert!(at.abs_diff(750_000) < 40_000, "{at}");
    ui.click(Find::key("play"));
    assert!(ui.read(Workspace::playing));
    ui.click(Find::key("play"));
    assert!(!ui.read(Workspace::playing));
    ui.click(Find::key("next"));
    let next = ui.read(Workspace::position);
    assert!(next > at);
    ui.click(Find::key("previous"));
    assert!(ui.read(Workspace::position) < next);

    // The timeline keeps its own wheel zoom inside its pane.
    let middle = point(&mut ui, "task-strip-0", 0.5, 0.5);
    ui.window().pointer_moved(middle);
    ui.settle();
    ui.window().pointer_moved(middle);
    ui.window().wheel([0., -200.]);
    ui.settle();
    assert!(ui.read(|v| v.session().unwrap().tasks.window().span) < 500_000);

    // A tree row selects a signal. The inspector plots or hides it.
    let row = point(&mut ui, "track-0", 0.5, 0.5);
    pointer(&mut ui, row, true, false);
    pointer(&mut ui, row, false, false);
    ui.settle();
    assert_eq!(
        ui.read(|v| v.session().unwrap().browser.selected()),
        Some(0)
    );
    assert!(has(&mut ui, "inspected") && has(&mut ui, "inspected-value"));
    ui.click(Find::key("plot"));
    assert!(!ui.read(|v| v.charts().unwrap().visible(0)));
    ui.click(Find::key("plot"));
    assert!(ui.read(|v| v.charts().unwrap().visible(0)));
    // The swatch hides the trace and undo restores it.
    ui.click(Find::key("swatch-1-0"));
    assert!(!ui.read(|v| v.charts().unwrap().visible(0)));
    ui.click(Find::key("undo-chart"));
    assert!(ui.read(|v| v.charts().unwrap().visible(0)));

    // The watches wait behind the timeline. A dock event brings them up.

    change(&mut ui, |v| v.change_panels(|p| p.show(Panel::Watches)));
    ui.settle();
    assert!(has(&mut ui, "watches") && !has(&mut ui, "replay-tasks"));
    for key in ["watch-0", "watch-toggle-0", "inspect-0", "watch-value-0"] {
        assert!(has(&mut ui, key), "{key}");
    }
    ui.click(Find::key("watch-toggle-0"));
    assert!(!ui.read(|v| v.charts().unwrap().visible(0)));
    ui.click(Find::key("watch-toggle-0"));
    // The browser button gives the charts the browser's width.
    ui.click(Find::key("toggle-browser"));
    ui.settle();
    assert!(!has(&mut ui, "browser"));
    let wide = ui.find(Find::key("chart-1")).rect;
    assert!(wide[2] > chart[2] + 200., "{wide:?}");
    // A watch row opens the browser again on its signal.
    ui.click(Find::key("inspect-0"));
    ui.settle();
    assert!(has(&mut ui, "browser") && has(&mut ui, "inspected"));

    // The PI demo opens in a second tab with its own charts.
    change(&mut ui, |v| v.open_demo(PI).unwrap());
    ui.settle();
    assert!(has(&mut ui, "file-1") && has(&mut ui, "watches") && !has(&mut ui, "replay-tasks"));
    assert_eq!(ui.read(Workspace::position), PEAK_US);
    // The speed and its command share a unit, so they share a chart.
    let charts = ui.read(|v| v.charts().unwrap().charts().to_vec());
    assert_eq!((charts.len(), charts[0].traces.len()), (1, 2));
    let first = charts[0].id.0;

    // The picker plots the trial number on a chart of its own.
    ui.click(Find::key("add-chart"));
    ui.settle();
    assert!(has(&mut ui, "chart-popup") && has(&mut ui, "chart-search") && has(&mut ui, "place-2"));
    ui.click(Find::key("place-2"));
    ui.settle();
    let charts = ui.read(|v| v.charts().unwrap().charts().to_vec());
    assert_eq!(charts.len(), 2);
    let (second, signal) = (charts[1].id.0, charts[1].traces[0].signal);
    // The trace menu overlays it on the first chart. It has no unit, so
    // it takes the right axis.
    ui.click(Find::key(format!("trace-{second}-{signal}")));
    ui.settle();
    for key in [
        "chart-popup",
        "trace-style",
        "measure-trace",
        "analyze-trace",
        "trace-destinations",
        "remove-trace",
    ] {
        assert!(has(&mut ui, key), "{key}");
    }
    ui.click(Find::key("trace-style"));
    for key in ["rename-input", "color-teal", "trace-color"] {
        assert!(has(&mut ui, key), "{key}");
    }
    ui.click(Find::key("trace-back"));
    ui.click(Find::key("trace-destinations"));
    ui.click(Find::key(format!("move-{first}")));
    ui.settle();
    let charts = ui.read(|v| v.charts().unwrap().charts().to_vec());
    assert_eq!(charts.len(), 1);
    assert_eq!(
        charts[0].traces.iter().map(|t| t.side).collect::<Vec<_>>(),
        [
            verlet_ui::Side::Left,
            verlet_ui::Side::Left,
            verlet_ui::Side::Right
        ]
    );
    assert!(!has(&mut ui, "chart-popup"));
    // A third signal with no unit finds both axes of that chart in use.
    ui.click(Find::key(format!("add-trace-{first}")));
    ui.settle();
    assert!(has(&mut ui, "place-3") && has(&mut ui, "add-to-new"));
    ui.click(Find::key("place-3"));
    assert_eq!(ui.read(|v| v.charts().unwrap().charts()[0].traces.len()), 3);
    ui.click(Find::key("add-to-new"));
    ui.settle();
    ui.click(Find::key("place-3"));
    ui.settle();
    assert_eq!(ui.read(|v| v.charts().unwrap().charts().len()), 2);
    // The chart menu makes the first chart taller.
    ui.click(Find::key(format!("menu-{first}")));
    ui.settle();
    for key in ["maximize", "duplicate", "down", "taller", "remove-chart"] {
        assert!(has(&mut ui, key), "{key}");
    }
    ui.click(Find::key("taller"));
    assert_eq!(ui.read(|v| v.charts().unwrap().charts()[0].height), 2);
    ui.settle();

    // Measure places A and B. Their statistics fill the strip and the
    // watch table. A drag on the chart moves the nearer cursor.
    ui.click(Find::key("measure"));
    let pixels = ui.picture(1.).pixels;
    let at = ui.read(|v| v.charts().unwrap().selection().unwrap().at);
    assert!(at[0] < at[1]);
    for key in [
        "measure-strip",
        "minimum",
        "maximum",
        "analyze-range",
        "measure-more",
    ] {
        assert!(has(&mut ui, key), "{key}");
    }
    // A hit target can still exist when padding has squeezed out its caption.
    // Only the glyph is colored against the neutral interior of each button.
    let stride = ui.read(|v| v.size[0] as usize);
    let (rgba, _) = pixels.as_chunks::<4>();
    for key in ["handle-A", "handle-B"] {
        let bounds = ui.find(Find::key(key)).rect;
        let x = bounds[0].ceil() as usize;
        let width = bounds[2].floor() as usize;
        let y = bounds[1].ceil() as usize;
        let mut ink = (y..y + bounds[3].floor() as usize).filter(|row| {
            let start = row * stride + x;
            rgba[start..start + width]
                .iter()
                .any(|[r, _, b, _]| r.abs_diff(*b) > 32)
        });
        let top = ink
            .next()
            .unwrap_or_else(|| panic!("missing caption for {key} at {bounds:?}"));
        let bottom = ink.next_back().unwrap_or(top);
        let center = bounds[1] + bounds[3] * 0.5;
        let caption = (top + bottom + 1) as f32 * 0.5;
        assert!(
            (caption - center).abs() <= 1.5,
            "{key} at {caption}, center {center}"
        );
    }
    assert!(has(
        &mut ui,
        &format!("watch-delta-{}", charts[0].traces[0].signal)
    ));
    let chart_key = format!("chart-{first}");
    let from = point(&mut ui, &chart_key, 0.2, 0.5);
    let to = point(&mut ui, &chart_key, 0.35, 0.5);
    pointer(&mut ui, from, true, false);
    ui.window().pointer_moved(to);
    ui.settle();
    pointer(&mut ui, to, false, false);
    let moved = ui.read(|v| v.charts().unwrap().selection().unwrap().at);
    assert!(moved[0] != at[0] && moved[1] == at[1], "{at:?} {moved:?}");
    // The focused chart steps the active cursor and plays with Space.
    press(&mut ui, Key::Right);
    let stepped = ui.read(|v| v.charts().unwrap().selection().unwrap().at);
    assert!(stepped[0] > moved[0]);
    press(&mut ui, Key::Char(' '));
    assert!(ui.read(Workspace::playing));
    press(&mut ui, Key::Char(' '));
    dump(&mut ui, "measure", [1280, 800]);

    // The table lists every metric. A pinned one stays below its chart.
    ui.click(Find::key("measure-more"));
    ui.settle();
    let pin = format!("pin-{first}-{}-Mean", charts[0].traces[0].signal);
    for key in [
        "measurements",
        "midpoint",
        "marker-name",
        "mark-point",
        pin.as_str(),
    ] {
        assert!(has(&mut ui, key), "{key}");
    }
    ui.click(Find::key(pin.as_str()));
    ui.click(Find::key("close-measures"));
    ui.settle();
    assert!(!has(&mut ui, "measurements"));
    assert!(has(
        &mut ui,
        &format!("pinned-{first}-{}-Mean", charts[0].traces[0].signal)
    ));

    // Frequency analysis reads the interval between A and B.
    ui.click(Find::key("analyze-range"));
    ui.settle();
    for key in [
        "analysis",
        "Frequency",
        "Spectrum",
        "setting-0",
        "apply-settings",
    ] {
        assert!(has(&mut ui, key), "{key}");
    }
    assert!(ui.read(|v| v.charts().unwrap().analysis().unwrap().result().count) > 2);
    ui.click(Find::key("Spectrum"));
    dump(&mut ui, "analysis", [1280, 800]);
    ui.click(Find::key("close-analysis"));
    ui.settle();
    // Shift-drag starts a new interval. Escape ends it.
    let from = point(&mut ui, &chart_key, 0.6, 0.5);
    let to = point(&mut ui, &chart_key, 0.8, 0.5);
    pointer(&mut ui, from, true, true);
    ui.window().pointer_moved(to);
    ui.settle();
    pointer(&mut ui, to, false, false);
    let fresh = ui.read(|v| v.charts().unwrap().selection().unwrap().at);
    assert!(fresh[0] > stepped[0] && fresh[1] > fresh[0], "{fresh:?}");
    press(&mut ui, Key::Escape);
    assert!(ui.read(|v| v.charts().unwrap().selection().is_none()));

    // The first tab kept its own layout and playhead.
    ui.click(Find::key("file-0"));
    ui.settle();
    assert_eq!(ui.read(|v| v.charts().unwrap().charts().len()), 1);
    assert!(ui.read(Workspace::position) < 1_000_000);
    assert!(has(&mut ui, "watches"));

    // A small window stacks every pane in one tab group, in both themes.
    resize(&mut ui, [900, 360]);
    assert!(has(&mut ui, "chart-toolbar") && has(&mut ui, "play"));
    assert!(!has(&mut ui, "browser") && !has(&mut ui, "replay-tasks") && !has(&mut ui, "status"));
    change(&mut ui, |v| v.change_panels(|p| p.show(Panel::Tasks)));
    resize(&mut ui, [480, 720]);
    ui.window()
        .set_theme(verlet_ui::style::themes().light().clone());
    ui.settle();
    assert!(has(&mut ui, "task-filter") && has(&mut ui, "task-strip-0"));
    let name = point(&mut ui, "task-name-0", 0.5, 0.5);
    let strip = point(&mut ui, "task-strip-0", 0.5, 0.5);
    assert!((name[1] - strip[1]).abs() <= 0.5, "{name:?} vs {strip:?}");
    assert!(!has(&mut ui, "previous") && has(&mut ui, "play") && has(&mut ui, "seek"));
    dump(&mut ui, "narrow-tasks", [480, 720]);
    ui.click(Find::key("toggle-browser"));
    ui.settle();
    assert!(has(&mut ui, "browser") && has(&mut ui, "search-file"));
    dump(&mut ui, "narrow-browser", [480, 720]);
    // The inspector and watches follow the playhead even with Analysis unmounted.
    assert!(!has(&mut ui, "chart-toolbar"));
    change(&mut ui, |v| v.seek(250_000));
    ui.settle();
    let reading = ui.read(|v| v.charts().unwrap().reading(0));
    assert!(
        matches!(&reading, Some(verlet_core::WatchEvent::Sample(s)) if s.value.to_string() == "8.96"),
        "{reading:?}"
    );
    resize(&mut ui, [1280, 800]);
    assert!(has(&mut ui, "browser") && has(&mut ui, "chart-1"));
    dump(&mut ui, "light", [1280, 800]);

    // A file that does not decode reports beside the open recordings.
    change(&mut ui, |v| drop(v.open("broken.mcap".into(), &[], 0)));
    ui.settle();
    assert!(has(&mut ui, "error") && has(&mut ui, "play"));
    // Closing the last tab returns to the start screen.
    ui.click(Find::key("close"));
    ui.settle();
    assert!(has(&mut ui, "file-0") && !has(&mut ui, "file-1") && !has(&mut ui, "error"));
    ui.click(Find::key("close"));
    ui.settle();
    assert!(has(&mut ui, "start") && !has(&mut ui, "workspace-dock"));
}

#[test]
fn a_browser_row_selects_on_a_press_and_drags_into_a_chart() {
    let clock = &mut Default::default();
    let mut ui = mounted(5, clock);
    let selected = |ui: &mut Mounted| ui.read(|v| v.session().unwrap().browser.selected());
    let arrow = |ui: &mut Mounted| ui.key(Key::Down);
    let at = |ui: &mut Mounted, key: &str| ui.find(Find::key(key)).center();
    // A press selects and gives the keyboard to the tree, before and after a drag.
    let press = at(&mut ui, "track-2");
    ui.window().pointer_moved(press);
    ui.window().pointer_pressed(PointerButton::Primary);
    ui.settle();
    ui.window().pointer_released(PointerButton::Primary);
    ui.settle();
    frames(&mut ui, clock);
    assert_eq!(selected(&mut ui), Some(2));
    arrow(&mut ui);
    frames(&mut ui, clock);
    assert_eq!(selected(&mut ui), Some(3));

    let chart = ui.read(|v| v.charts().unwrap().charts()[0].id.0);
    let [from, to] = ["track-1".to_owned(), format!("chart-{chart}")].map(|k| at(&mut ui, &k));
    let shows = |ui: &mut Mounted| ui.read(|v| v.charts().unwrap().charts()[0].traces.len());
    let traces = shows(&mut ui);
    assert!(!ui.read(|v| v.charts().unwrap().charts()[0].shows(SignalId::Raw(1))));
    for cancel in [true, false] {
        ui.window().pointer_moved(from);
        ui.window().pointer_pressed(PointerButton::Primary);
        ui.settle();
        ui.window().pointer_moved([from[0] + 9., from[1]]);
        ui.settle();
        ui.window().pointer_moved(to);
        ui.settle();
        assert!(ui.has(Find::key("trace-drop-preview")));
        if cancel {
            ui.window().pointer_cancelled(PointerButton::Primary);
            ui.settle();
        }
        ui.window().pointer_released(PointerButton::Primary);
        ui.settle();
        frames(&mut ui, clock);
        assert!(!ui.has(Find::key("drag-cursor")));
        assert_eq!(shows(&mut ui), traces + usize::from(!cancel));
    }
    assert_eq!(selected(&mut ui), Some(1));
    arrow(&mut ui);
    frames(&mut ui, clock);
    assert_eq!(selected(&mut ui), Some(2));
}

#[test]
fn replay_shortcuts_only_run_on_the_background() {
    let (mut view, _) = workspace();
    view.open_demo(PI).unwrap();
    let mut ui = mount(view, [1280., 800.]);
    ui.key(Key::End);
    assert!(ui.read(Workspace::position) > PEAK_US);
    ui.key(Key::Home);
    ui.key(Key::Right);
    assert!(ui.read(Workspace::position) > 0);
    ui.key(Key::Left);
    assert_eq!(ui.read(Workspace::position), 0);
    ui.key(Key::Char(' '));
    assert!(ui.read(Workspace::playing));
    ui.key(Key::Char(' '));
    for key in ["search-file", "track-0", "toggle-browser"] {
        ui.click(Find::key(key));
        assert!(ui.focused().is_some(), "{key}");
        for input in [Key::End, Key::Home, Key::Right, Key::Left, Key::Char(' ')] {
            ui.key(input);
            assert_eq!(ui.read(Workspace::position), 0, "{input:?} on {key}");
            assert!(!ui.read(Workspace::playing), "{input:?} on {key}");
        }
    }
    assert!(ui.warnings().is_empty(), "{:?}", ui.warnings());
}

/// The chart and the watches read the playhead. Only the clock moves here, so
/// a read that the view does not track would leave them behind the transport.
#[test]
fn playback_redraws_the_chart_and_the_watches() {
    let (mut view, page) = workspace();
    view.open_demo(PI).unwrap();
    let mut ui = mount(view, [1280., 800.]);
    let chart = |ui: &mut Mounted| {
        let [x, y, w, h] = ui.find(Find::key("chart-1")).rect.map(|n| n as u32);
        let picture = ui.picture(1.);
        (y..y + h)
            .flat_map(|y| (x..x + w).map(move |x| [x, y]))
            .map(|at| picture.pixel(at))
            .collect::<Vec<_>>()
    };
    let value = |ui: &Mounted| ui.find(Find::key("watch-value-0")).text;
    ui.click(Find::key("play"));
    let mut last = (value(&ui), chart(&mut ui));
    for ms in [400., 800.] {
        page.clock.set(ms);
        ui.advance(std::time::Duration::from_millis(16));
        ui.settle();
        let next = (value(&ui), chart(&mut ui));
        assert!(next.0 != last.0, "watch still reads {}", next.0);
        assert!(next.1 != last.1, "chart did not move");
        last = next;
    }
    assert!(ui.warnings().is_empty(), "{:?}", ui.warnings());
}
