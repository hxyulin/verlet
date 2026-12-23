use super::*;
use crate::tracks::tests::recording;

const SPEED: SignalId = SignalId::Raw(0);
const FLAG: SignalId = SignalId::Raw(1);

/// `test.speed` in rad/s and the unitless `test.flag`, 70 ms long, with the
/// playhead at the end.
fn board() -> Board {
    let board = Board::open(Rc::new(recording()));
    board.seek(70_000);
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
    let board = board();
    assert_eq!(
        ids(&board),
        [
            (1, vec![(SPEED, Side::Left)]),
            (2, vec![(FLAG, Side::Left)])
        ]
    );
    assert!(board.visible(0) && board.visible(1));
    assert!(!board.can_undo());
    // The whole 70 ms recording fits the shortest window.
    assert_eq!(board.span(), 100_000);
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
