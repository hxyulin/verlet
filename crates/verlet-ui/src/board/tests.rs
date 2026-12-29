use super::*;
use crate::test_ui::TestUi;
use crate::tracks::tests::recording;
use rxui::Find;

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
    fn board_ref(&self) -> Option<&Board> {
        Some(&self.board)
    }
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
    fn build(&self, ui: &mut Ui<'_, Self>) {
        ui.part(|this, ui| this.board.view(ui));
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
    use crate::test_ui::rendered;
    let stage = Stage {
        board: board(),
        paused: 0,
        toggled: 0,
    };
    let mut ui = rendered(stage, [1000., 700.]);
    ui.picture(1.);
    type T = TestUi<Stage>;
    let has = |ui: &mut T, key: &str| ui.has(Find::key(key));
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
    ui.click(Find::key("menu-2"));
    ui.picture(1.);
    for key in [
        "chart-popup",
        "rename",
        "maximize",
        "duplicate",
        "remove-chart",
    ] {
        assert!(has(&mut ui, key), "{key}");
    }
    ui.click(Find::key("maximize"));
    ui.picture(1.);
    assert_eq!(ui.read(|s| s.board.maximized()), Some(ChartId(2)));
    assert!(!has(&mut ui, "chart-1") && !has(&mut ui, "chart-popup"));
    ui.click(Find::key("undo-chart"));
    ui.picture(1.);
    assert!(has(&mut ui, "chart-1"));

    // The trace menu moves the flag onto the right axis of the first chart.
    ui.click(Find::key("trace-2-1"));
    ui.picture(1.);
    for key in [
        "measure-trace",
        "analyze-trace",
        "trace-style",
        "trace-destinations",
        "remove-trace",
    ] {
        assert!(has(&mut ui, key), "{key}");
    }
    ui.click(Find::key("trace-destinations"));
    ui.click(Find::key("move-1"));
    ui.picture(1.);
    assert_eq!(
        ui.read(|s| ids(&s.board)),
        [(1, vec![(SPEED, Side::Left), (FLAG, Side::Right)])]
    );
    assert!(has(&mut ui, "trace-1-1") && !has(&mut ui, "chart-2"));

    // Measure pauses the host and opens the A/B strip.
    ui.click(Find::key("measure"));
    ui.picture(1.);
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
    ui.click(Find::key("measure-more"));
    ui.picture(1.);
    assert!(has(&mut ui, "measurements"));
    ui.click(Find::key("close-measures"));
    ui.picture(1.);

    // The measured interval feeds the frequency analysis.
    ui.click(Find::key("analyze-range"));
    ui.picture(1.);
    assert!(has(&mut ui, "analysis") && has(&mut ui, "Spectrum"));
    ui.click(Find::key("Spectrum"));
    ui.picture(1.);
    ui.click(Find::key("close-analysis"));
    ui.picture(1.);
    assert!(ui.read(|s| s.board.analysis().is_none()));

    // Escape ends the measurement, and Space on the chart plays.
    ui.click(Find::key("chart-1"));
    ui.key(Key::Escape);
    assert!(ui.read(|s| s.board.selection().is_none()));
    ui.key(Key::Char(' '));
    assert_eq!(ui.read(|s| s.toggled), 1);
    assert_eq!(ui.picture(1.).pixels.len(), 1000 * 700 * 4);
}

#[test]
#[ignore = "requires system fonts"]
fn native_controls_rearrange_and_drag_recorded_traces() {
    use crate::test_ui::rendered;
    let stage = Stage {
        board: board(),
        paused: 0,
        toggled: 0,
    };
    let mut ui = rendered(stage, [1100., 700.]);
    ui.picture(1.);
    ui.click(Find::key("menu-2"));
    ui.click(Find::key("beside"));
    ui.picture(1.);
    let bounds = |ui: &mut TestUi<Stage>, key: &'static str| ui.find(Find::key(key)).rect;
    let [a, b] = ["chart-1", "chart-2"].map(|key| bounds(&mut ui, key));
    assert!(a[0] + a[2] < b[0]);
    assert!(ui.has(Find::key("column-divider-2")));
    ui.resize([500., 700.]);
    ui.settle();
    let [a, b] = ["chart-1", "chart-2"].map(|key| bounds(&mut ui, key));
    assert!(a[1] + a[3] < b[1]);
    ui.resize([1100., 700.]);
    ui.settle();
    let [from, to] = ["trace-2-1", "chart-1"].map(|key| {
        let b = bounds(&mut ui, key);
        [b[0] + b[2] * 0.5, b[1] + b[3] * 0.5]
    });
    ui.window().pointer_moved(from);
    ui.window().pointer_pressed(PointerButton::Primary);
    ui.window().pointer_moved(to);
    ui.settle();
    assert!(ui.has(Find::key("trace-drop-preview")));
    ui.window().pointer_released(PointerButton::Primary);
    ui.settle();
    assert_eq!(
        ui.read(|s| ids(&s.board)),
        [(1, vec![(SPEED, Side::Left), (FLAG, Side::Right)])]
    );
    ui.click(Find::key("undo-chart"));
    assert!(ui.has(Find::key("column-divider-2")));
    ui.click(Find::key("undo-chart"));
    assert!(ui.has(Find::key("row-divider-1")));
}

/// Every label and button that shows, cut to its visible part, by chart.
fn visible_parts(ui: &TestUi<Stage>, chart: usize) -> Vec<(String, [f32; 4])> {
    ui.find_all(Find::containing("").inside(Find::key(format!("group-{chart}"))))
        .into_iter()
        .filter(|e| !e.text.is_empty() && e.visible[2] > 0. && e.visible[3] > 0.)
        .map(|e| (e.text, e.visible))
        .collect()
}
#[test]
#[ignore = "requires system fonts"]
fn native_controls_keep_every_chart_part_inside_its_chart() {
    use crate::test_ui::rendered;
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
    let mut ui = rendered(stage, [1100., 700.]);
    ui.picture(1.);
    // Side by side down to 672 pixels, then on top of each other.
    for width in [1100, 700, 672, 500, 340] {
        ui.resize([width as f32, 700.]);
        ui.picture(1.);
        for chart in [1, 2] {
            let bounds = |key: String| ui.find(Find::key(key)).rect;
            let group = bounds(format!("group-{chart}"));
            let plot = bounds(format!("chart-{chart}"));
            // The header keeps one line, so the plot keeps its height.
            assert!((plot[1] - group[1] - 45.).abs() < 1., "{width}: {plot:?}");
            assert!(plot[3] >= 60. && plot[2] >= 100., "{width}: {plot:?}");
            let parts = visible_parts(&ui, chart);
            assert!(parts.iter().any(|(text, _)| text == "+ Trace"));
            for (i, (text, a)) in parts.iter().enumerate() {
                assert!(
                    a[0] >= group[0] - 1. && a[0] + a[2] <= group[0] + group[2] + 1.,
                    "{width}: {text} at {a:?} leaves {group:?}"
                );
                for (other, b) in &parts[i + 1..] {
                    let apart = a[0] + a[2] <= b[0] + 1.
                        || b[0] + b[2] <= a[0] + 1.
                        || a[1] + a[3] <= b[1] + 1.
                        || b[1] + b[3] <= a[1] + 1.;
                    assert!(apart, "{width}: {text} at {a:?} covers {other} at {b:?}");
                }
            }
        }
    }

    // The readout stays in a plot that is too narrow for it beside the pointer.
    let plot = ui.find(Find::key("chart-1")).rect;
    let position = [plot[0] + plot[2] * 0.45, plot[1] + plot[3] * 0.5];
    ui.window().pointer_moved(position);
    ui.settle();
    let time = ui
        .find_all(Find::containing("µs"))
        .into_iter()
        .find(|e| e.text.ends_with("µs"))
        .expect("readout");
    assert!(time.rect[2] <= time.visible[2] + 0.5, "{time:?}");
}
type Headless = rxui::TestUi<Stage>;
fn headless(size: [u32; 2], board: Board) -> Headless {
    Headless::new(
        Stage {
            board,
            paused: 0,
            toggled: 0,
        },
        size.map(|n| n as f32),
    )
}
fn center(ui: &mut Headless, key: &str) -> [f32; 2] {
    ui.find(Find::key(key)).center()
}
fn hint(ui: &mut Headless) -> Option<String> {
    ui.find_all(Find::key("trace-drop-preview"))
        .first()
        .map(|e| e.text.clone())
}
fn hold(ui: &mut Headless, from: [f32; 2], to: [f32; 2]) {
    ui.window().pointer_moved(from);
    ui.window().pointer_pressed(PointerButton::Primary);
    ui.window().pointer_moved([from[0] + 8., from[1]]);
    ui.settle();
    ui.window().pointer_moved(to);
    ui.settle();
}
#[test]
fn a_held_trace_follows_the_modifiers_and_every_cancellation_drops_nothing() {
    let mut ui = headless([1100, 700], board());
    let before = ui.read(|s| ids(&s.board));
    let [from, to] = ["trace-2-1", "chart-1"].map(|key| center(&mut ui, key));
    for escape in [true, false] {
        hold(&mut ui, from, to);
        assert_eq!(hint(&mut ui).unwrap(), "Move to right axis");
        // The keys act without motion.
        ui.window().set_modifiers(rxui::Modifiers {
            alt: true,
            ..Default::default()
        });
        ui.settle();
        assert_eq!(hint(&mut ui).unwrap(), "Copy to right axis");
        ui.window().set_modifiers(rxui::Modifiers {
            alt: false,
            ..Default::default()
        });
        ui.settle();
        assert_eq!(hint(&mut ui).unwrap(), "Move to right axis");
        assert_eq!(ui.window().cursor(), rxui::Cursor::Grabbing);
        // Outside the window the drag waits.
        ui.drag_outside();
        ui.settle();
        assert!(hint(&mut ui).is_none());
        ui.window().pointer_moved(to);
        ui.settle();
        assert!(hint(&mut ui).is_some());
        if escape {
            ui.key(Key::Escape);
        } else {
            ui.window().pointer_cancelled(PointerButton::Primary);
            ui.settle();
        }
        assert!(!ui.has(Find::key("drag-cursor")));
        assert!(ui.read(|s| !s.board.trace_drag.active()));
        ui.window().pointer_released(PointerButton::Primary);
        ui.settle();
        assert_eq!(ui.read(|s| ids(&s.board)), before);
    }
    // The legend name still opens its menu on a press that hardly moves.
    ui.window().pointer_moved(from);
    ui.window().pointer_pressed(PointerButton::Primary);
    ui.settle();
    ui.window().pointer_moved([from[0] + 3., from[1]]);
    ui.settle();
    ui.window().pointer_released(PointerButton::Primary);
    ui.settle();
    assert!(ui.has(Find::key("remove-trace")));
}

#[test]
fn a_chart_refuses_a_trace_that_it_shows() {
    let mut board = board();
    board
        .edit(Edit::Copy(ChartId(2), FLAG, Some(ChartId(1))))
        .unwrap();
    let mut ui = headless([1100, 700], board);
    let before = ui.read(|s| ids(&s.board));
    let [from, to, own] = ["trace-2-1", "chart-1", "chart-2"].map(|key| center(&mut ui, key));
    hold(&mut ui, from, to);
    assert_eq!(hint(&mut ui).unwrap(), "Already here");
    assert_eq!(ui.window().cursor(), rxui::Cursor::Forbidden);
    ui.window().pointer_released(PointerButton::Primary);
    ui.settle();
    assert_eq!(ui.read(|s| ids(&s.board)), before);
    // Its own chart is no destination, and no error either.
    hold(&mut ui, from, own);
    assert!(hint(&mut ui).is_none() && ui.has(Find::key("drag-cursor")));
    ui.window().pointer_released(PointerButton::Primary);
    ui.settle();
    assert_eq!(ui.read(|s| ids(&s.board)), before);
    assert!(ui.read(|s| s.board.error().is_none()));
}

#[test]
fn a_held_title_shows_its_edge_and_escape_keeps_the_layout() {
    let mut ui = headless([1100, 700], board());
    let before = ui.read(|s| ids(&s.board));
    let [from, to] = ["title-2", "chart-1"].map(|key| center(&mut ui, key));
    hold(&mut ui, from, to);
    assert!(ui.has(Find::key("drag-cursor")));
    assert!(ui.has(Find::key("drop-preview")));
    ui.key(Key::Escape);
    assert!(!ui.has(Find::key("drop-preview")));
    ui.window().pointer_released(PointerButton::Primary);
    ui.settle();
    assert_eq!(ui.read(|s| ids(&s.board)), before);
    assert!(ui.read(|s| s.board.moving.is_none() && !s.board.can_undo()));
    // The same gesture moves the chart above the first one.
    let above = {
        let b = ui.find(Find::key("group-1")).rect;
        [b[0] + b[2] * 0.5, b[1] + b[3] * 0.25]
    };
    hold(&mut ui, from, above);
    ui.window().pointer_released(PointerButton::Primary);
    ui.settle();
    assert_eq!(
        ui.read(|s| ids(&s.board).iter().map(|c| c.0).collect::<Vec<_>>()),
        [2, 1]
    );
}

#[test]
fn a_drag_held_near_the_edge_scrolls_the_charts() {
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
            let b = ui.find(Find::key("chart-stack")).rect;
            let range = ui.read(|s| {
                s.board.stack.content_size()[1] - f64::from(s.board.stack.area_size()[1])
            });
            assert!(range > 100., "{range}");
            [b[0] + 300., b[1] + b[3] - 3.]
        };
        hold(&mut ui, start, edge);
        for _ in 0..100 {
            ui.advance(std::time::Duration::from_millis(16));
        }
        let offset = ui.read(|s| s.board.stack.offset()[1]);
        assert!(offset > 100., "{from}: {offset}");
        ui.window().pointer_cancelled(PointerButton::Primary);
        ui.settle();
        assert!(!ui.has(Find::key("drag-cursor")));
    }
}

#[test]
fn moving_the_cursor_updates_the_readout_without_redrawing_traces() {
    use crate::plot::TRACE_DRAWS;
    let mut ui = headless([1100, 700], board());
    let [x, y, w, h] = ui.find(Find::key("chart-1")).rect;
    // RXUI's debug verifier runs every canvas a second time offscreen
    // (rxui-core/src/check.rs). Count only drawings requested by the frame.
    ui.window().set_checks(false);
    let before = TRACE_DRAWS.get();
    assert!(before >= 2);
    let mut times = vec![];
    for f in [0.2, 0.35, 0.6] {
        ui.window().pointer_moved([x + w * f, y + h / 2.]);
        ui.settle();
        times.push(
            ui.find_all(Find::containing("µs"))
                .into_iter()
                .find(|e| e.text.ends_with("µs"))
                .expect("time readout")
                .text,
        );
        assert_eq!(TRACE_DRAWS.get(), before);
    }
    assert!(times.windows(2).all(|pair| pair[0] != pair[1]));
}
