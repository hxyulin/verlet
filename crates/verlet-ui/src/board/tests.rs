use super::*;
use crate::tracks::tests::recording;

const SPEED: SignalId = SignalId::Raw(0);
const FLAG: SignalId = SignalId::Raw(1);

/// Show the 70 ms of target samples in a fixed window. The playhead uses
/// recorder time, which can be longer than the simulated target timeline.
fn board() -> Board {
    let mut board = Board::open(Rc::new(recording()));
    board.seek(board.tracks.recording.duration_us());
    board.span = 100_000;
    board
}

fn ids(board: &Board) -> Vec<(usize, Vec<(SignalId, Side)>)> {
    board
        .charts()
        .iter()
        .map(|c| {
            (
                c.id.0,
                c.traces.iter().map(|t| (t.signal, t.side)).collect(),
            )
        })
        .collect()
}

struct Stage {
    board: Board,
    paused: usize,
    toggled: usize,
}

impl Host for Stage {
    fn board(&mut self) -> Option<&mut Board> {
        Some(&mut self.board)
    }

    fn toggle_play(&mut self) {
        self.toggled += 1;
    }

    fn pause(&mut self) {
        self.paused += 1;
    }
}

impl rxui::View for Stage {
    fn view(&self, cx: &mut ViewContext<'_, Self>) -> impl IntoElement {
        self.board.view(cx)
    }
}

#[test]
fn a_recording_opens_with_one_chart_per_unit() {
    let tracks = Rc::new(recording());
    let duration = tracks.recording.duration_us();
    let board = Board::open(tracks);
    assert_eq!(
        ids(&board),
        [
            (1, vec![(SPEED, Side::Left)]),
            (2, vec![(FLAG, Side::Left)])
        ]
    );
    assert!(board.visible(0) && board.visible(1));
    assert!(!board.can_undo());
    assert_eq!(board.span(), duration.clamp(100_000, 5_000_000));
}

#[test]
fn edits_follow_the_axis_rule_and_undo_one_step_each() {
    let mut board = board();
    // A unit that the chart does not show takes its right axis.
    board
        .edit(Edit::Move(ChartId(2), FLAG, Some(ChartId(1))))
        .unwrap();
    assert_eq!(
        ids(&board),
        [(1, vec![(SPEED, Side::Left), (FLAG, Side::Right)])]
    );
    // A rejected edit keeps the layout and says why.
    let before = ids(&board);
    assert!(
        board
            .edit(Edit::Place(board.source(1), Some(ChartId(1))))
            .is_err()
    );
    assert_eq!(ids(&board), before);
    assert_eq!(board.error(), Some("Already here"));

    board.toggle(1);
    assert!(!board.visible(1) && board.error().is_none());
    board.edit(Edit::Duplicate(ChartId(1))).unwrap();
    assert_eq!(board.charts().len(), 2);
    board.edit(Edit::Maximize(ChartId(1))).unwrap();
    assert_eq!(board.maximized(), Some(ChartId(1)));

    for (charts, visible, maximized) in [(2, false, false), (1, false, false), (1, true, false)] {
        board.undo();
        assert_eq!(board.charts().len(), charts);
        assert_eq!(board.visible(1), visible);
        assert_eq!(board.maximized().is_some(), maximized);
    }
    board.undo();
    assert_eq!(board.charts().len(), 2);
    assert!(!board.can_undo());
}

#[test]
fn a_measurement_reads_at_its_cursor_and_ends_with_its_trace() {
    let mut board = board();
    let at_playhead = board.reading(0).unwrap();
    assert_eq!(at_playhead.time_us(), 70_000);

    board.start_measure(None, None);
    let selection = board.selection().unwrap();
    assert_eq!(
        (selection.focus.chart, selection.focus.signal),
        (ChartId(1), SPEED)
    );
    let [a, b] = selection.at;
    assert!(a < b && b <= 70_000);
    // Watches read at the active cursor instead of the playhead.
    let active = selection.at[selection.active];
    assert_eq!(board.reading(0).unwrap().time_us(), active);

    // The frequency analysis takes the measured interval.
    board.analyze(None);
    let analysis = board.analysis().unwrap();
    assert!(analysis.result().count > 0);

    // Hiding the measured trace ends the measurement. Undo does not
    // bring it back.
    board.toggle(0);
    assert!(board.selection().is_none());
    board.undo();
    assert!(board.visible(0) && board.selection().is_none());

    // A named trace is measured from the press.
    board.start_measure(Some((ChartId(2), FLAG)), Some(20_000));
    let selection = board.selection().unwrap();
    assert_eq!(selection.focus.signal, FLAG);
    assert_eq!(selection.at, [20_000, 20_000]);
}

/// Needs a graphics adapter and system fonts, like the desktop's
/// `native_controls` tests.
#[test]
#[ignore]
fn native_controls_edit_measure_and_analyze_on_the_rendered_board() {
    use rxui::{KeyEvent, Modifiers, TestUi, drawing::GraphicsContext};
    let graphics = pollster::block_on(GraphicsContext::headless()).unwrap();
    let stage = Stage {
        board: board(),
        paused: 0,
        toggled: 0,
    };
    let mut ui = TestUi::new(&graphics, [1000, 700], stage).unwrap();
    ui.painter_mut().fonts_mut().load_system_fonts();
    ui.render().unwrap();
    type T = TestUi<Stage>;
    let has = |ui: &mut T, key: &str| ui.element(key).unwrap().is_some();
    for key in [
        "chart-toolbar",
        "measure",
        "undo-chart",
        "add-chart",
        "chart-stack",
        "chart-1",
        "chart-2",
        "trace-1-0",
        "swatch-1-0",
        "add-trace-1",
        "menu-1",
        "menu-2",
    ] {
        assert!(has(&mut ui, key), "{key}");
    }

    // The chart menu maximizes one chart, and undo restores the stack.
    ui.click("menu-2").unwrap();
    ui.render().unwrap();
    for key in [
        "chart-popup",
        "rename",
        "maximize",
        "duplicate",
        "remove-chart",
    ] {
        assert!(has(&mut ui, key), "{key}");
    }
    ui.click("maximize").unwrap();
    ui.render().unwrap();
    assert_eq!(ui.read(|s| s.board.maximized()), Some(ChartId(2)));
    assert!(!has(&mut ui, "chart-1") && !has(&mut ui, "chart-popup"));
    ui.click("undo-chart").unwrap();
    ui.render().unwrap();
    assert!(has(&mut ui, "chart-1"));

    // The trace menu moves the flag onto the right axis of the first chart.
    ui.click("trace-2-1").unwrap();
    ui.render().unwrap();
    for key in [
        "measure-trace",
        "analyze-trace",
        "trace-style",
        "trace-destinations",
        "remove-trace",
    ] {
        assert!(has(&mut ui, key), "{key}");
    }
    assert!(ui.click("trace-destinations").unwrap());
    ui.click("move-1").unwrap();
    ui.render().unwrap();
    assert_eq!(
        ui.read(|s| ids(&s.board)),
        [(1, vec![(SPEED, Side::Left), (FLAG, Side::Right)])]
    );
    assert!(has(&mut ui, "trace-1-1") && !has(&mut ui, "chart-2"));

    // Measure pauses the host and opens the A/B strip.
    ui.click("measure").unwrap();
    ui.render().unwrap();
    assert_eq!(ui.read(|s| s.paused), 1);
    assert!(ui.read(|s| s.board.selection().is_some()));
    for key in [
        "measure-strip",
        "handle-A",
        "handle-B",
        "analyze-range",
        "measure-more",
    ] {
        assert!(has(&mut ui, key), "{key}");
    }
    ui.click("measure-more").unwrap();
    ui.render().unwrap();
    assert!(has(&mut ui, "measurements"));
    ui.click("close-measures").unwrap();
    ui.render().unwrap();

    // The measured interval feeds the frequency analysis.
    ui.click("analyze-range").unwrap();
    ui.render().unwrap();
    assert!(has(&mut ui, "analysis") && has(&mut ui, "Spectrum"));
    ui.click("Spectrum").unwrap();
    ui.render().unwrap();
    ui.click("close-analysis").unwrap();
    ui.render().unwrap();
    assert!(ui.read(|s| s.board.analysis().is_none()));

    // Escape ends the measurement, and Space on the chart plays.
    let press = |ui: &mut T, key| {
        ui.key(KeyEvent {
            key,
            physical_key: Default::default(),
            pressed: true,
            repeat: false,
            modifiers: Modifiers::default(),
        })
        .unwrap()
    };
    ui.click("chart-1").unwrap();
    press(&mut ui, KeyboardKey::Escape);
    assert!(ui.read(|s| s.board.selection().is_none()));
    press(&mut ui, KeyboardKey::Space);
    assert_eq!(ui.read(|s| s.toggled), 1);
    assert_eq!(ui.render().unwrap().len(), 1000 * 700 * 4);
}

#[test]
#[ignore = "requires a graphics adapter and system fonts"]
fn native_controls_rearrange_and_drag_recorded_traces() {
    use rxui::{PointerEvent, TestUi, drawing::GraphicsContext};
    let graphics = pollster::block_on(GraphicsContext::headless()).unwrap();
    let stage = Stage {
        board: board(),
        paused: 0,
        toggled: 0,
    };
    let mut ui = TestUi::new(&graphics, [1100, 700], stage).unwrap();
    ui.painter_mut().fonts_mut().load_system_fonts();
    ui.render().unwrap();
    assert!(ui.click("menu-2").unwrap());
    assert!(ui.click("beside").unwrap());
    ui.render().unwrap();
    let bounds =
        |ui: &mut TestUi<Stage>, key: &'static str| ui.element(key).unwrap().unwrap().bounds;
    let [a, b] = ["chart-1", "chart-2"].map(|key| bounds(&mut ui, key));
    assert!(a.x + a.width < b.x);
    assert!(ui.element("column-divider-2").unwrap().is_some());
    ui.resize([500, 700]);
    ui.prepare().unwrap();
    let [a, b] = ["chart-1", "chart-2"].map(|key| bounds(&mut ui, key));
    assert!(a.y + a.height < b.y);
    ui.resize([1100, 700]);
    ui.prepare().unwrap();
    let [from, to] = ["trace-2-1", "chart-1"].map(|key| {
        let b = bounds(&mut ui, key);
        [b.x + b.width * 0.5, b.y + b.height * 0.5]
    });
    ui.pointer(PointerEvent::Pressed(from)).unwrap();
    ui.pointer(PointerEvent::Moved(to)).unwrap();
    assert!(ui.element("trace-drop-preview").unwrap().is_some());
    ui.pointer(PointerEvent::Released(to)).unwrap();
    assert_eq!(
        ui.read(|s| ids(&s.board)),
        [(1, vec![(SPEED, Side::Left), (FLAG, Side::Right)])]
    );
    assert!(ui.click("undo-chart").unwrap());
    assert!(ui.element("column-divider-2").unwrap().is_some());
    assert!(ui.click("undo-chart").unwrap());
    assert!(ui.element("row-divider-1").unwrap().is_some());
}

/// Every label and button that shows, cut to its visible part, by chart.
fn visible_parts(ui: &mut rxui::TestUi<Stage>, chart: usize) -> Vec<(String, rxui::Bounds)> {
    ui.prepare().unwrap();
    let group = rxui::Key::from(format!("group-{chart}"));
    let elements: Vec<_> = ui.ui().elements().collect();
    let inside = |mut parent: Option<rxui::ElementId>| {
        while let Some(e) = elements.iter().find(|e| Some(e.id) == parent) {
            if e.key == Some(&group) {
                return true;
            }
            parent = e.parent;
        }
        false
    };
    elements
        .iter()
        .filter(|e| e.text.is_some() && inside(e.parent))
        .filter_map(|e| {
            let (b, clip) = (e.bounds, e.clip_bounds);
            let (x, y) = (b.x.max(clip.x), b.y.max(clip.y));
            let width = (b.x + b.width).min(clip.x + clip.width) - x;
            let height = (b.y + b.height).min(clip.y + clip.height) - y;
            (width > 0. && height > 0.).then(|| {
                let part = rxui::Bounds {
                    x,
                    y,
                    width,
                    height,
                };
                (e.text.unwrap().to_owned(), part)
            })
        })
        .collect()
}

#[test]
#[ignore = "requires a graphics adapter and system fonts"]
fn native_controls_keep_every_chart_part_inside_its_chart() {
    use rxui::{PointerEvent, TestUi, drawing::GraphicsContext};
    let graphics = pollster::block_on(GraphicsContext::headless()).unwrap();
    let mut board = board();
    board
        .edit(Edit::Rename(ChartId(1), None, "Left wheel velocity".into()))
        .unwrap();
    board
        .edit(Edit::Arrange(
            ChartId(2),
            ChartId(1),
            crate::layout::Edge::Right,
        ))
        .unwrap();
    let stage = Stage {
        board,
        paused: 0,
        toggled: 0,
    };
    let mut ui = TestUi::new(&graphics, [1100, 700], stage).unwrap();
    ui.painter_mut().fonts_mut().load_system_fonts();
    ui.render().unwrap();
    // Side by side down to 672 pixels, then on top of each other.
    for width in [1100, 700, 672, 500, 340] {
        ui.resize([width, 700]);
        ui.render().unwrap();
        for chart in [1, 2] {
            let mut bounds = |key: String| ui.element(key).unwrap().unwrap().bounds;
            let group = bounds(format!("group-{chart}"));
            let plot = bounds(format!("chart-{chart}"));
            // The header keeps one line, so the plot keeps its height.
            assert!((plot.y - group.y - 45.).abs() < 1., "{width}: {plot:?}");
            assert!(
                plot.height >= 60. && plot.width >= 100.,
                "{width}: {plot:?}"
            );
            let parts = visible_parts(&mut ui, chart);
            assert!(parts.iter().any(|(text, _)| text == "+ Trace"));
            for (i, (text, a)) in parts.iter().enumerate() {
                assert!(
                    a.x >= group.x - 1. && a.x + a.width <= group.x + group.width + 1.,
                    "{width}: {text} at {a:?} leaves {group:?}"
                );
                for (other, b) in &parts[i + 1..] {
                    let apart = a.x + a.width <= b.x + 1.
                        || b.x + b.width <= a.x + 1.
                        || a.y + a.height <= b.y + 1.
                        || b.y + b.height <= a.y + 1.;
                    assert!(apart, "{width}: {text} at {a:?} covers {other} at {b:?}");
                }
            }
        }
    }

    // The readout stays in a plot that is too narrow for it beside the pointer.
    let plot = ui.element("chart-1").unwrap().unwrap().bounds;
    let position = [plot.x + plot.width * 0.45, plot.y + plot.height * 0.5];
    ui.pointer(PointerEvent::Moved(position)).unwrap();
    ui.prepare().unwrap();
    let time = ui
        .ui()
        .elements()
        .find(|e| e.text.is_some_and(|t| t.ends_with("µs")))
        .expect("readout");
    let (b, clip) = (time.bounds, time.clip_bounds);
    assert!(b.x + b.width <= clip.x + clip.width, "{b:?} in {clip:?}");
}

type Headless = rxui::TestUi<Stage, rxui::FixedMeasure>;

fn headless(size: [u32; 2], board: Board) -> Headless {
    let stage = Stage {
        board,
        paused: 0,
        toggled: 0,
    };
    let mut ui = Headless::with_measure(size, stage, rxui::FixedMeasure).unwrap();
    ui.settle().unwrap();
    ui
}

fn center(ui: &mut Headless, key: &'static str) -> [f32; 2] {
    let b = ui.element(key).unwrap().expect(key);
    let b = b.visible_bounds().expect(key);
    [b.x + b.width * 0.5, b.y + b.height * 0.5]
}

fn hint(ui: &mut Headless) -> Option<String> {
    let e = ui.element("trace-drop-preview").unwrap()?;
    e.text.map(str::to_owned)
}

/// Press at `from` and hold over `to`.
fn hold(ui: &mut Headless, from: [f32; 2], to: [f32; 2]) {
    use rxui::PointerEvent::{Moved, Pressed};
    ui.pointer(Pressed(from)).unwrap();
    ui.pointer(Moved([from[0] + 8., from[1]])).unwrap();
    ui.pointer(Moved(to)).unwrap();
    ui.settle().unwrap();
}

fn key_event(key: rxui::KeyboardKey, pressed: bool) -> rxui::KeyEvent {
    rxui::KeyEvent {
        key,
        physical_key: Default::default(),
        pressed,
        repeat: false,
        modifiers: Default::default(),
    }
}

#[test]
fn a_held_trace_follows_the_modifiers_and_every_cancellation_drops_nothing() {
    use rxui::{Cursor, KeyboardKey, PointerEvent};
    let mut ui = headless([1100, 700], board());
    let before = ui.read(|s| ids(&s.board));
    let [from, to] = ["trace-2-1", "chart-1"].map(|key| center(&mut ui, key));
    for escape in [true, false] {
        hold(&mut ui, from, to);
        assert_eq!(hint(&mut ui).unwrap(), "Move to right axis");
        // The keys act without motion.
        ui.key(key_event(KeyboardKey::Alt, true)).unwrap();
        assert_eq!(hint(&mut ui).unwrap(), "Copy to right axis");
        ui.key(key_event(KeyboardKey::Alt, false)).unwrap();
        assert_eq!(hint(&mut ui).unwrap(), "Move to right axis");
        assert_eq!(ui.ui().cursor(), Cursor::Grabbing);
        // Outside the window the drag waits.
        ui.pointer(PointerEvent::Left).unwrap();
        assert!(hint(&mut ui).is_none());
        ui.pointer(PointerEvent::Moved(to)).unwrap();
        assert!(hint(&mut ui).is_some());
        if escape {
            ui.key(key_event(KeyboardKey::Escape, true)).unwrap();
        } else {
            ui.pointer(PointerEvent::Cancelled).unwrap();
        }
        assert!(ui.element("drag-cursor").unwrap().is_none());
        assert!(ui.read(|s| !s.board.trace_drag.active()));
        ui.pointer(PointerEvent::Released(to)).unwrap();
        assert_eq!(ui.read(|s| ids(&s.board)), before);
    }
    // The legend name still opens its menu on a press that hardly moves.
    ui.pointer(PointerEvent::Pressed(from)).unwrap();
    ui.pointer(PointerEvent::Moved([from[0] + 3., from[1]]))
        .unwrap();
    ui.pointer(PointerEvent::Released([from[0] + 3., from[1]]))
        .unwrap();
    assert!(ui.element("remove-trace").unwrap().is_some());
}

#[test]
fn a_chart_refuses_a_trace_that_it_shows() {
    use rxui::{Cursor, PointerEvent};
    let mut board = board();
    board
        .edit(Edit::Copy(ChartId(2), FLAG, Some(ChartId(1))))
        .unwrap();
    let mut ui = headless([1100, 700], board);
    let before = ui.read(|s| ids(&s.board));
    let [from, to, own] = ["trace-2-1", "chart-1", "chart-2"].map(|key| center(&mut ui, key));
    hold(&mut ui, from, to);
    assert_eq!(hint(&mut ui).unwrap(), "Already here");
    assert_eq!(ui.ui().cursor(), Cursor::NoDrop);
    ui.pointer(PointerEvent::Released(to)).unwrap();
    assert_eq!(ui.read(|s| ids(&s.board)), before);
    // Its own chart is no destination, and no error either.
    hold(&mut ui, from, own);
    assert!(hint(&mut ui).is_none() && ui.element("drag-cursor").unwrap().is_some());
    ui.pointer(PointerEvent::Released(own)).unwrap();
    assert_eq!(ui.read(|s| ids(&s.board)), before);
    assert!(ui.read(|s| s.board.error().is_none()));
}

#[test]
fn a_held_title_shows_its_edge_and_escape_keeps_the_layout() {
    use rxui::{KeyboardKey, PointerEvent};
    let mut ui = headless([1100, 700], board());
    let before = ui.read(|s| ids(&s.board));
    let [from, to] = ["title-2", "chart-1"].map(|key| center(&mut ui, key));
    hold(&mut ui, from, to);
    assert!(ui.element("drag-cursor").unwrap().is_some());
    assert!(ui.element("drop-preview").unwrap().is_some());
    ui.key(key_event(KeyboardKey::Escape, true)).unwrap();
    assert!(ui.element("drop-preview").unwrap().is_none());
    ui.pointer(PointerEvent::Released(to)).unwrap();
    assert_eq!(ui.read(|s| ids(&s.board)), before);
    assert!(ui.read(|s| s.board.moving.is_none() && !s.board.can_undo()));
    // The same gesture moves the chart above the first one.
    let above = {
        let b = ui.element("group-1").unwrap().unwrap().bounds;
        [b.x + b.width * 0.5, b.y + b.height * 0.25]
    };
    hold(&mut ui, from, above);
    ui.pointer(PointerEvent::Released(above)).unwrap();
    assert_eq!(
        ui.read(|s| ids(&s.board).iter().map(|c| c.0).collect::<Vec<_>>()),
        [2, 1]
    );
}

#[test]
fn a_drag_held_near_the_edge_scrolls_the_charts() {
    use rxui::PointerEvent;
    let mut board = board();
    for _ in 0..4 {
        board.edit(Edit::Duplicate(ChartId(2))).unwrap();
    }
    for from in ["trace-1-0", "title-1"] {
        let mut ui = headless([1100, 500], {
            let mut fresh = Board::open(board.tracks.clone());
            fresh.layout = board.layout.clone();
            fresh
        });
        let start = center(&mut ui, from);
        let edge = {
            let b = ui.element("chart-stack").unwrap().unwrap();
            assert!(b.scroll_range[1] > 100., "{:?}", b.scroll_range);
            [b.bounds.x + 300., b.bounds.y + b.bounds.height - 3.]
        };
        hold(&mut ui, start, edge);
        for ms in (0..1600).step_by(16) {
            ui.runtime()
                .begin_frame(std::time::Duration::from_millis(ms));
            ui.settle().unwrap();
        }
        let stack = ui.element("chart-stack").unwrap().unwrap();
        assert!(
            stack.scroll_offset[1] > 100.,
            "{from}: {:?}",
            stack.scroll_offset
        );
        ui.pointer(PointerEvent::Cancelled).unwrap();
        assert!(ui.element("drag-cursor").unwrap().is_none());
    }
}
