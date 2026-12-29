//! The Browser rows and the slot table over a catalog with colliding
//! paths and arrays far larger than one page. Every source counts its calls.
use super::*;
use crate::browse::Key;
use crate::browse::{Filter, Item, MORE};
pub(crate) enum TreeCommand {
    Select(Key),
    Expand(Key, bool),
}
use std::sync::atomic::{AtomicUsize, Ordering};
use verlet_core::{
    Descriptor, Field, Length, MockSignal, MockTarget, ScalarType, Selector, Type, Unit,
    tree::{ARRAY_PAGE, NodeRef},
};

pub(crate) const SAMPLES: usize = 100_000;
pub(crate) const MOTORS: usize = 200;

type Declared<'a> = (&'a str, &'a str, Descriptor);

fn real() -> Descriptor {
    Descriptor::scalar(ScalarType::F32).with_unit(Unit::RadiansPerSecond)
}

fn count() -> Descriptor {
    Descriptor::scalar(ScalarType::U64).with_unit(Unit::Count)
}

/// ID, display path and schema. `raw.speed` displays the path of a field of
/// `motor.state`. The two voltages share one path. `gate` has a declaration
/// below it.
pub(crate) fn declared() -> Vec<Declared<'static>> {
    let motor = Descriptor::record(
        "Motor",
        vec![
            Field::new("speed", real()),
            Field::new(
                "pid",
                Descriptor::record("Pid", vec![Field::new("kp", real())]),
            ),
        ],
    );
    let state = Descriptor::record(
        "MotorState",
        vec![Field::new("speed", real()), Field::new("current", real())],
    );
    vec![
        ("motor.state", "motor.state", state),
        ("raw.speed", "motor.state.speed", count()),
        ("adc.voltage", "bus.voltage", real()),
        ("est.voltage", "bus.voltage", real()),
        ("gate", "gate", count()),
        ("gate.level", "gate.level", count()),
        (
            "wave.samples",
            "wave.samples",
            Descriptor::array(count(), Length::Fixed(SAMPLES)),
        ),
        (
            "bank.motors",
            "bank.motors",
            Descriptor::array(motor, Length::AtMost(MOTORS)),
        ),
    ]
}

fn zero(descriptor: &Descriptor) -> Value {
    match &descriptor.ty {
        Type::Scalar(ScalarType::F32) => Value::F32(0.),
        Type::Scalar(_) | Type::InvocationId => Value::U64(0),
        Type::Record { fields, .. } => Value::Record(
            fields
                .iter()
                .map(|f| (f.name.clone(), zero(&f.value)))
                .collect(),
        ),
        Type::Array { element, length } => Value::Array(vec![zero(element); length.maximum()]),
    }
}

pub(crate) fn target(reads: &Arc<AtomicUsize>, declared: Vec<Declared<'_>>) -> MockTarget {
    let mut target = MockTarget::new("bench".parse().unwrap());
    for (id, path, descriptor) in declared {
        let reads = reads.clone();
        let value = descriptor.clone();
        let signal = MockSignal::structured(id.parse().unwrap(), descriptor, move |_| {
            reads.fetch_add(1, Ordering::Relaxed);
            Ok(zero(&value))
        });
        target.add_signal(signal.with_path(path)).unwrap();
    }
    target
}

pub(crate) fn open(runtime: &Runtime, target: MockTarget) -> verlet_core::Session {
    let id = runtime.attach_mock(target).unwrap();
    runtime.client().open(id).unwrap()
}

fn tab(runtime: &Runtime, target: MockTarget) -> Tab {
    Tab::from_workspace(Workspace::empty(open(runtime, target)).unwrap())
}

pub(crate) fn value(id: &str, select: Vec<Selector>) -> NodeRef {
    NodeRef::Value {
        capability: id.parse().unwrap(),
        select,
    }
}

fn field(name: &str) -> Selector {
    Selector::Field(name.into())
}

fn labels(tab: &Tab) -> Vec<String> {
    let state = &tab.browse.state;
    (0..state.rows().len())
        .map(|i| state.rows().get_at(i).unwrap().label.clone())
        .collect()
}

fn row(tab: &Tab, label: &str) -> Key {
    let state = &tab.browse.state;
    (0..state.rows().len())
        .map(|i| state.rows().get_at(i).unwrap())
        .find(|node| node.label == label)
        .unwrap_or_else(|| panic!("no row {label}"))
        .key
        .clone()
}

/// The row of one reference. Element labels repeat across arrays.
fn row_at(tab: &Tab, at: &NodeRef) -> Key {
    let state = &tab.browse.state;
    (0..state.rows().len())
        .map(|i| state.rows().get_at(i).unwrap().key.clone())
        .find(
            |key| matches!(tab.browse.item(key), Some(Item::Node { at: found, .. }) if found == at),
        )
        .expect("listed reference")
        .clone()
}

/// What a pointer or key does: propose, accept, then settle.
pub(crate) fn command(tab: &mut Tab, command: TreeCommand) {
    let before = tab.browse.row();
    match command {
        TreeCommand::Expand(k, open) => tab.browse.state.set_open(k, open),
        TreeCommand::Select(k) => {
            let rows = tab.browse.state.rows();
            let selected = rxui::Selection::default();
            rows.with(|rows| {
                selected.select(rows.iter().find(|n| n.key == k).expect("visible row"))
            });
            tab.browse.selection = selected
                .get()
                .and_then(|id| rows.get(id))
                .map(|n| n.key.clone());
        }
    }
    tab.settle_tree(before.as_ref());
}

pub(super) fn fold(tab: &mut Tab, label: &str, open: bool) {
    let key = row(tab, label);
    command(tab, TreeCommand::Expand(key, open));
}

fn click(tab: &mut Tab, label: &str) {
    let key = row(tab, label);
    command(tab, TreeCommand::Select(key));
}

fn elements(tab: &Tab) -> usize {
    labels(tab).iter().filter(|l| l.starts_with('[')).count()
}

fn selected_path(tab: &Tab) -> Option<&str> {
    tab.selected.map(|i| tab.work.nodes[i].path.as_str())
}

#[test]
fn colliding_paths_keep_a_row_and_a_slot_per_declaration() {
    let reads = Arc::new(AtomicUsize::new(0));
    let runtime = Runtime::new();
    for reversed in [false, true] {
        let mut order = declared();
        if reversed {
            order.reverse();
        }
        let mut tab = tab(&runtime, target(&reads, order));
        let rows = labels(&tab);
        // Only the rows that share a name show an ID.
        for label in [
            "voltage · adc.voltage",
            "voltage · est.voltage",
            "speed · motor.state",
            "speed · raw.speed",
            "current",
            "level",
        ] {
            assert_eq!(rows.iter().filter(|l| *l == label).count(), 1, "{label}");
        }
        // A field and a declaration that display one path stay two signals.
        let member = value("motor.state", vec![field("speed")]);
        let declaration = value("raw.speed", vec![]);
        let found = tab.work.signals_at("motor.state.speed");
        assert_eq!(found.len(), 2);
        assert!(found.contains(&member) && found.contains(&declaration));
        click(&mut tab, "speed · raw.speed");
        let raw = tab.selected.unwrap();
        click(&mut tab, "speed · motor.state");
        let speed = tab.selected.unwrap();
        assert_ne!(raw, speed);
        assert_eq!(tab.work.signal_slot(&declaration), Some(raw));
        assert_eq!(tab.work.signal_slot(&member), Some(speed));
        let signal = |i: usize| tab.work.nodes[i].signal.as_ref().unwrap();
        for (slot, id, ty, label) in [
            (raw, "raw.speed", "u64", "speed · raw.speed"),
            (speed, "motor.state", "f32", "speed · motor.state"),
        ] {
            assert_eq!(tab.work.nodes[slot].path, "motor.state.speed");
            assert_eq!(signal(slot).id.as_str(), id);
            assert_eq!(signal(slot).descriptor.ty.to_string(), ty);
            assert_eq!(signal(slot).label, label);
        }
        assert_eq!(signal(speed).selection, [field("speed")]);
        assert!(signal(raw).selection.is_empty());
        // Unique paths keep the shortest label that tells them apart.
        let short = |tab: &mut Tab, at: NodeRef| {
            let slot = tab.work.ensure_signal(&at).unwrap();
            tab.work.nodes[slot].signal.as_ref().unwrap().label.clone()
        };
        assert_eq!(
            short(&mut tab, value("motor.state", vec![field("current")])),
            "current"
        );
        // A scalar with a declaration below it is a signal and a branch.
        let gate = row(&tab, "gate");
        assert!(
            tab.browse.state.rows().with(|rows| rows
                .iter()
                .find(|r| r.key == gate)
                .unwrap()
                .branch)
        );
        click(&mut tab, "gate");
        assert_eq!(selected_path(&tab), Some("gate"));
        click(&mut tab, "level");
        assert_eq!(selected_path(&tab), Some("gate.level"));
    }
    assert_eq!(reads.load(Ordering::Relaxed), 0);
}

#[test]
fn a_second_scalar_at_a_path_cannot_claim_the_rows_below_it() {
    let reads = Arc::new(AtomicUsize::new(0));
    let runtime = Runtime::new();
    let mut order = declared();
    order.push(("gate.alt", "gate", real()));
    // A catalog path can spell an index. It is not a selection.
    order.push(("GIMBAL.motors[0].flags", "GIMBAL.motors[0].flags", count()));
    order.push(("GIMBAL.motors[1].flags", "GIMBAL.motors[1].flags", count()));
    let mut tab = tab(&runtime, target(&reads, order));
    let rows = labels(&tab);
    let at = |label: &str| rows.iter().position(|l| l == label).unwrap();
    // Both scalars, then a group of the same name that owns the level.
    assert!(at("gate · gate") < at("gate · gate.alt"));
    assert!(at("gate · gate.alt") < at("gate") && at("gate") + 1 == at("level"));
    for label in ["gate · gate", "gate · gate.alt"] {
        let key = row(&tab, label);
        assert!(
            !tab.browse.state.rows().with(|rows| rows
                .iter()
                .find(|r| r.key == key)
                .unwrap()
                .branch)
        );
    }
    click(&mut tab, "gate");
    assert_eq!(tab.selected, None);
    assert_eq!(tab.browse.selected(), Some(&NodeRef::Group("gate".into())));
    click(&mut tab, "gate · gate.alt");
    let alt = tab.selected.unwrap();
    assert_eq!(
        tab.work.nodes[alt].signal.as_ref().unwrap().id.as_str(),
        "gate.alt"
    );
    for (path, label) in [
        ("GIMBAL.motors[0].flags", "motors[0].flags"),
        ("GIMBAL.motors[1].flags", "motors[1].flags"),
    ] {
        let slot = tab.work.slot_by_path(path).unwrap();
        let node = &tab.work.nodes[slot];
        assert_eq!(node.at, value(path, vec![]));
        assert_eq!(node.signal.as_ref().unwrap().label, label);
    }
}

#[test]
fn nested_watch_labels_keep_the_outer_index_even_when_declarations_collide() {
    let reads = Arc::new(AtomicUsize::new(0));
    let runtime = Runtime::new();
    let group = Descriptor::record(
        "Group",
        vec![Field::new(
            "axes",
            Descriptor::array(count(), Length::Fixed(4)),
        )],
    );
    let banks = Descriptor::array(group, Length::Fixed(2));
    for shared in [false, true] {
        let mut order = vec![("drive", "motor.groups", banks.clone())];
        if shared {
            order.push(("aux", "motor.groups", banks.clone()));
        }
        let mut tab = tab(&runtime, target(&reads, order));
        for index in 0..2 {
            let at = value(
                "drive",
                vec![Selector::Index(index), field("axes"), Selector::Index(3)],
            );
            let slot = tab.work.ensure_signal(&at).unwrap();
            let suffix = if shared { " · drive" } else { "" };
            assert_eq!(
                tab.work.nodes[slot].signal.as_ref().unwrap().label,
                format!("groups[{index}].axes[3]{suffix}")
            );
        }
    }
    assert_eq!(reads.load(Ordering::Relaxed), 0);
}

#[test]
fn groups_and_records_list_every_row_at_once() {
    let reads = Arc::new(AtomicUsize::new(0));
    let runtime = Runtime::new();
    let names: Vec<_> = (0..150).map(|i| format!("zone{i}.temp")).collect();
    let wide = Descriptor::record(
        "Wide",
        (0..100)
            .map(|i| Field::new(format!("f{i}"), count()))
            .collect(),
    );
    let mut order: Vec<_> = names
        .iter()
        .map(|name| (name.as_str(), name.as_str(), real()))
        .collect();
    order.push(("wide", "wide", wide));
    let tab = tab(&runtime, target(&reads, order));
    let rows = labels(&tab);
    // Only an array pages. 150 groups with a signal each, then 100 fields.
    assert_eq!(rows.len(), 150 * 2 + 1 + 100);
    assert!(!rows.iter().any(|l| l == MORE));
    // A value outside any group comes before the first heading.
    assert_eq!(rows[..2], ["wide", "f0"]);
    assert_eq!(rows[101..104], ["zone0", "temp", "zone1"]);
}

#[test]
fn search_continues_after_two_hundred_matches_without_reading_the_device() {
    use crate::browse::HITS;
    let reads = Arc::new(AtomicUsize::new(0));
    let runtime = Runtime::new();
    let fields = (0..=HITS)
        .map(|i| Field::new(format!("counter{i}"), count()))
        .collect();
    let bank = Descriptor::record("Bank", fields);
    let mut tab = tab(&runtime, target(&reads, vec![("bank", "bank", bank)]));
    tab.narrow("counter".into(), Filter::All);
    let rows = labels(&tab);
    assert_eq!(rows.len(), HITS + 1);
    assert_eq!(rows.last().unwrap(), MORE);
    click(&mut tab, MORE);
    assert_eq!(selected_path(&tab), Some("bank.counter200"));
    assert!(!labels(&tab).iter().any(|l| l == MORE));
    assert_eq!(reads.load(Ordering::Relaxed), 0);
}

#[test]
fn arrays_open_one_page_per_request() {
    let reads = Arc::new(AtomicUsize::new(0));
    let runtime = Runtime::new();
    let mut tab = tab(&runtime, target(&reads, declared()));
    // Records start open. No array lists an element until asked.
    assert!(labels(&tab).iter().any(|l| l == "current"));
    assert_eq!(elements(&tab), 0);

    fold(&mut tab, "samples", true);
    assert_eq!(elements(&tab), ARRAY_PAGE);
    assert_eq!(labels(&tab).iter().filter(|l| *l == MORE).count(), 1);
    // The request loads the next page and moves to its first row.
    click(&mut tab, MORE);
    assert_eq!(elements(&tab), 2 * ARRAY_PAGE);
    assert_eq!(selected_path(&tab), Some("wave.samples[64]"));
    assert_eq!(tab.work.nodes.len(), 1);

    // A distant element opens its own page, with a request on either side.
    let far = value("wave.samples", vec![Selector::Index(70_000)]);
    let slot = tab.work.ensure_signal(&far).unwrap();
    tab.select(slot);
    assert_eq!(tab.browse.selected(), Some(&far));
    assert_eq!(elements(&tab), 3 * ARRAY_PAGE);
    let rows = labels(&tab);
    let at = |label: &str| rows.iter().position(|l| l == label).unwrap();
    assert_eq!(rows[at("[127]") + 1], MORE);
    assert_eq!(at("[127]") + 2, at("[69952]"));
    assert_eq!(rows[at("[70015]") + 1], MORE);
    let label = &tab.work.nodes[slot].signal.as_ref().unwrap().label;
    assert_eq!(label, "samples[70000]");

    // An element of records opens one level. Its record waits for a request.
    fold(&mut tab, "motors", true);
    assert_eq!(elements(&tab), 4 * ARRAY_PAGE);
    assert!(!labels(&tab).iter().any(|l| l == "kp"));
    let third = row_at(&tab, &value("bank.motors", vec![Selector::Index(3)]));
    command(&mut tab, TreeCommand::Expand(third, true));
    fold(&mut tab, "pid", true);
    click(&mut tab, "kp");
    assert_eq!(selected_path(&tab), Some("bank.motors[3].pid.kp"));
    let kp = tab.selected.unwrap();
    let label = &tab.work.nodes[kp].signal.as_ref().unwrap().label;
    assert_eq!(label, "motors[3].pid.kp");

    // Closing a branch drops its rows and keeps the slots.
    fold(&mut tab, "samples", false);
    assert_eq!(elements(&tab), ARRAY_PAGE);
    assert_eq!(tab.work.nodes.len(), 3);
    assert_eq!(reads.load(Ordering::Relaxed), 0);
}

#[test]
fn search_reaches_fields_that_no_branch_shows() {
    let reads = Arc::new(AtomicUsize::new(0));
    let runtime = Runtime::new();
    let mut tab = tab(&runtime, target(&reads, declared()));
    fold(&mut tab, "motor", false);
    let before = labels(&tab);

    // A complete index names one element far outside the first page.
    tab.narrow("samples[70000]".into(), Filter::All);
    assert_eq!(labels(&tab), ["samples[70000]"]);
    assert_eq!(selected_path(&tab), Some("wave.samples[70000]"));
    tab.narrow("MOTORS[150].pid.KP".into(), Filter::All);
    assert_eq!(selected_path(&tab), Some("bank.motors[150].pid.kp"));
    assert_eq!(labels(&tab), ["motors[150].pid.kp"]);

    // Without an index the array stands for the field, with a hint.
    tab.narrow("kp".into(), Filter::All);
    assert_eq!(labels(&tab), ["bank.motors"]);
    assert_eq!(tab.selected, None);
    let hit = row(&tab, "bank.motors");
    assert!(matches!(
        tab.browse.item(&hit),
        Some(Item::Node { hint: Some(hint), .. }) if hint == "pid.kp"
    ));
    // The result opens like any array.
    fold(&mut tab, "bank.motors", true);
    assert_eq!(elements(&tab), ARRAY_PAGE);

    // A result inside a closed branch still shows, and a record lists its fields.
    tab.narrow("motor.state".into(), Filter::All);
    assert_eq!(
        labels(&tab),
        [
            "motor.state",
            "speed · motor.state",
            "current",
            "speed · raw.speed"
        ]
    );
    assert_eq!(selected_path(&tab), Some("motor.state.speed"));
    let first = tab.work.nodes[tab.selected.unwrap()]
        .signal
        .as_ref()
        .unwrap();
    assert_eq!(first.id.as_str(), "motor.state");

    tab.narrow("voltage est".into(), Filter::All);
    assert_eq!(labels(&tab), ["voltage · est.voltage"]);
    tab.narrow("samples[100000]".into(), Filter::All);
    assert!(labels(&tab).is_empty() && tab.selected.is_none());

    // Clearing the search restores the folds from before it.
    tab.narrow(String::new(), Filter::All);
    assert_eq!(labels(&tab), before);
    assert_eq!(reads.load(Ordering::Relaxed), 0);
}

#[test]
fn paths_flatten_to_one_heading_each_and_repeated_results_name_their_parent() {
    let reads = Arc::new(AtomicUsize::new(0));
    let runtime = Runtime::new();
    let order = [
        "drive.rr.speed",
        "drive.rr.current",
        "drive.mode",
        "drive.rl.speed",
        "drive.rl.pid.kp",
        "uptime",
    ]
    .map(|path| (path, path, real()));
    let mut tab = tab(&runtime, target(&reads, order.to_vec()));
    let all = [
        "uptime",
        "drive",
        "mode",
        "drive.rr",
        "speed",
        "current",
        "drive.rl",
        "speed",
        "drive.rl.pid",
        "kp",
    ];
    assert_eq!(labels(&tab), all);
    let levels: Vec<_> = tab
        .browse
        .state
        .rows()
        .with(|rows| rows.iter().map(|r| r.level).collect());
    assert_eq!(levels, [1, 1, 2, 1, 2, 2, 1, 2, 1, 2]);
    // Headings after the first row have space above them.
    let heights: Vec<_> = (0..4).map(|i| tab.browse.rows[i].1).collect();
    assert_eq!(heights, [25., 34., 25., 34.]);

    // A closed heading counts its rows and leaves the paths below it alone.
    fold(&mut tab, "drive.rl", false);
    let folded = labels(&tab);
    assert_eq!(folded[6..], ["drive.rl", "drive.rl.pid", "kp"]);
    let heading = tab.browse.heading(&row(&tab, "drive.rl")).unwrap();
    assert_eq!((heading.rows, heading.keep), (1, 1));

    tab.narrow("speed".into(), Filter::All);
    assert_eq!(labels(&tab), ["rr.speed", "rl.speed"]);
    let Some(Item::Node {
        flat: Some(flat), ..
    }) = tab.browse.item(&row(&tab, "rl.speed"))
    else {
        panic!("a flat result")
    };
    assert_eq!(flat.name, "speed");
    assert_eq!(flat.context, ["drive.rl", "rl"]);
    tab.narrow(String::new(), Filter::All);
    assert_eq!(labels(&tab), folded);

    // Revealing a signal opens its own heading only.
    fold(&mut tab, "drive", false);
    let slot = tab
        .work
        .ensure_signal(&value("drive.rl.speed", vec![]))
        .unwrap();
    tab.select(slot);
    assert_eq!(selected_path(&tab), Some("drive.rl.speed"));
    assert!(!labels(&tab).iter().any(|l| l == "mode"));
    assert_eq!(reads.load(Ordering::Relaxed), 0);
}

#[test]
fn slots_keep_their_signals_when_the_catalog_changes() {
    let reads = Arc::new(AtomicUsize::new(0));
    let runtime = Runtime::new();
    let pump = Pump::new(|| true).unwrap();
    let mut tab = tab(&runtime, target(&reads, declared()));
    let speed_at = value("motor.state", vec![field("speed")]);
    let voltage_at = value("est.voltage", vec![]);
    let speed = tab.work.ensure_signal(&speed_at).unwrap();
    let voltage = tab.work.ensure_signal(&voltage_at).unwrap();
    tab.work
        .watch(speed, WatchOptions::new(50), true, &pump)
        .unwrap();
    tab.work
        .watch(voltage, WatchOptions::new(20), false, &pump)
        .unwrap();
    tab.select(voltage);
    let plotted = tab.work.charts.list()[0].traces[0].signal;
    assert_eq!(plotted, crate::charts::SignalId::Raw(speed));

    // New declarations before and after the old ones move every row.
    let mut grown = declared();
    grown.insert(0, ("adc.current", "bus.current", real()));
    grown.push(("motor.temp", "motor.temp", real()));
    tab.work.session = open(&runtime, target(&reads, grown)).into();
    tab.refresh_catalog();
    assert_eq!(tab.work.signal_slot(&speed_at), Some(speed));
    assert_eq!(tab.work.signal_slot(&voltage_at), Some(voltage));
    assert_eq!(tab.work.nodes[speed].at, speed_at);
    assert!(tab.work.nodes.iter().all(|n| n.stale.is_none()));
    let rows: Vec<_> = tab
        .work
        .rows
        .iter()
        .map(|r| (r.node, r.options.rate_hz))
        .collect();
    assert_eq!(rows, [(speed, 50), (voltage, 20)]);
    assert!(tab.work.rows.iter().all(model::Row::running));
    assert_eq!(tab.work.charts.list()[0].traces[0].signal, plotted);
    assert_eq!(tab.selected, Some(voltage));
    assert_eq!(tab.browse.selected(), Some(&voltage_at));
    let added = tab
        .work
        .ensure_signal(&value("adc.current", vec![]))
        .unwrap();
    assert_eq!(added, 2);

    // Another type at the same reference cannot take over a live watch.
    let mut changed = declared();
    changed[0].2 = Descriptor::record(
        "MotorState",
        vec![Field::new("speed", count()), Field::new("current", real())],
    );
    changed.retain(|(id, ..)| *id != "est.voltage");
    tab.work.session = open(&runtime, target(&reads, changed)).into();
    tab.refresh_catalog();
    let node = &tab.work.nodes[speed];
    assert!(node.stale.as_ref().unwrap().contains("another type"));
    assert_eq!(
        node.signal.as_ref().unwrap().descriptor.ty.to_string(),
        "f32"
    );
    assert_eq!(tab.work.ensure_signal(&speed_at), Some(speed));
    let error = tab
        .work
        .watch(speed, WatchOptions::new(10), false, &pump)
        .unwrap_err();
    assert!(error.contains("another type"));
    let row = tab.work.row(speed).unwrap();
    assert!(row.running() && row.options.rate_hz == 50);
    assert_eq!(tab.work.charts.list()[0].traces[0].signal, plotted);
    // A dropped declaration keeps its watch. The tree moves to its group.
    assert!(
        tab.work.nodes[voltage]
            .stale
            .as_ref()
            .unwrap()
            .contains("no longer")
    );
    assert!(tab.work.row(voltage).is_some());
    assert_eq!(tab.selected, None);
    assert_eq!(tab.browse.selected(), Some(&NodeRef::Group("bus".into())));

    // Once the watch has gone the slot follows the catalog.
    tab.work.remove(speed);
    assert_eq!(tab.work.ensure_signal(&speed_at), Some(speed));
    let node = &tab.work.nodes[speed];
    assert_eq!(
        node.signal.as_ref().unwrap().descriptor.ty.to_string(),
        "u64"
    );
    assert!(node.stale.is_none());
}

#[test]
fn browsing_never_asks_the_target() {
    let reads = Arc::new(AtomicUsize::new(0));
    let runtime = Runtime::new();
    let mut tab = tab(&runtime, target(&reads, declared()));
    for label in ["samples", "motors"] {
        fold(&mut tab, label, true);
        click(&mut tab, MORE);
    }
    for query in ["speed", "samples[99999]", "kp", "", "bus"] {
        tab.narrow(query.into(), Filter::All);
    }
    click(&mut tab, "voltage · adc.voltage");
    // A flat page for automation or a manual choice stops at its limit.
    let page = tab.work.subscriptions("", 0, 300, None, |_| true);
    assert_eq!(page.len(), 300);
    for at in &page {
        assert!(tab.work.signal_at(at).is_some());
    }
    assert!(tab.work.signals_at("wave.samples[99999]").len() == 1);
    tab.refresh_catalog();
    assert!(tab.work.nodes.len() < 8);
    assert_eq!(reads.load(Ordering::Relaxed), 0);
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_controls_for_paged_signals() {
    use rxui::{Key as KeyboardKey, Role as SemanticRole, TestUi};

    let reads = Arc::new(AtomicUsize::new(0));
    let runtime = Arc::new(Runtime::new());
    let session = open(&runtime, target(&reads, declared()));
    let mut desk = Desk::new(runtime, Pump::new(|| true).unwrap(), None).unwrap();
    desk.tabs
        .push(Tab::from_workspace(Workspace::empty(session).unwrap()));
    let size = [1180, 780];
    let mut ui = crate::tests::rendered(desk, size.map(|v| v as f32));

    frame(&mut ui, "signals", size);
    let item = |ui: &mut TestUi<Desk, rxui::render::engine::Engine>, label: &str| {
        ui.find_all((SemanticRole::TreeItem, label))
            .into_iter()
            .next()
            .map(|n| (n.name, n.expanded))
    };
    // Two rows that share a name are told apart for assistive technology too.
    assert!(item(&mut ui, "speed · motor.state").is_some());
    assert!(item(&mut ui, "speed · raw.speed").is_some());
    let (samples, expanded) = item(&mut ui, "samples").unwrap();
    assert_eq!(expanded, Some(false));
    let update = ui.window().start_accessibility("Verlet");
    let target_node = update
        .nodes
        .iter()
        .find(|(_, n)| n.role() == accesskit::Role::TreeItem && n.label() == Some(samples.as_str()))
        .expect("samples")
        .0;
    assert!(ui.window().accessibility_action(&accesskit::ActionRequest {
        action: accesskit::Action::Expand,
        target_tree: accesskit::TreeId::ROOT,
        target_node,
        data: None
    }));
    ui.settle();
    frame(&mut ui, "signals-page", size);
    assert_eq!(item(&mut ui, "samples").unwrap().1, Some(true));
    assert!(item(&mut ui, "[0]").is_some());

    // The request row sits two rows above the end. Reaching it by keyboard
    // loads the next page and continues on its first element.
    let first = ui.read(|d| row_at(&d.tabs[0], &value("wave.samples", vec![Selector::Index(0)])));
    ui.click(Find::key(first));
    key(&mut ui, KeyboardKey::End);
    key(&mut ui, KeyboardKey::Up);
    key(&mut ui, KeyboardKey::Up);
    frame(&mut ui, "signals-more", size);
    let selected = ui.read(|d| {
        let tab = &d.tabs[0];
        tab.selected.map(|i| tab.work.nodes[i].path.clone())
    });
    assert_eq!(selected.as_deref(), Some("wave.samples[64]"));
    assert_eq!(ui.read(|d| elements(&d.tabs[0])), 2 * ARRAY_PAGE);
    assert!(item(&mut ui, "[64]").is_some());
    // A search starts at the top. Clearing it returns to the same rows.
    // Nothing else in this window scrolls.
    let top = |ui: &mut TestUi<Desk, rxui::render::engine::Engine>| {
        ui.settle();
        ui.read(|d| d.tabs[0].scroll.offset()[1])
    };
    let before = top(&mut ui);
    assert!(before > 0.);
    ui.click(Find::key("search"));
    ui.write("voltage");
    assert_eq!(top(&mut ui), 0.);
    key(&mut ui, KeyboardKey::Escape);
    assert_eq!(top(&mut ui), before);
    for offset in [before / 2., before] {
        ui.read(|d| d.tabs[0].scroll.set_offset([0., offset]));
        ui.settle();
        let saved = top(&mut ui);
        ui.update(|d, cx| {
            d.change_panels(|dock| dock.toggle(crate::docking::Panel::Browser));
            cx.notify();
        });
        panel(&mut ui, crate::docking::Panel::Browser);
        assert_eq!(top(&mut ui), saved);
        assert!(item(&mut ui, "[64]").is_some() || offset < before);
    }
    assert_eq!(reads.load(Ordering::Relaxed), 0);
}

#[cfg(target_os = "macos")]
mod costs {
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::cell::Cell;

    thread_local! {
        static ALLOCS: Cell<u64> = const { Cell::new(0) };
    }

    struct Heap;
    #[global_allocator]
    static HEAP: Heap = Heap;

    // SAFETY: System receives each allocation and release unchanged. Counting
    // uses a constant-initialized thread-local integer and cannot allocate.
    unsafe impl GlobalAlloc for Heap {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            ALLOCS.set(ALLOCS.get().wrapping_add(1));
            // SAFETY: layout comes from the caller of GlobalAlloc::alloc.
            unsafe { System.alloc(layout) }
        }
        unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
            ALLOCS.set(ALLOCS.get().wrapping_add(1));
            // SAFETY: layout comes from the caller of GlobalAlloc::alloc_zeroed.
            unsafe { System.alloc_zeroed(layout) }
        }
        unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
            ALLOCS.set(ALLOCS.get().wrapping_add(1));
            // SAFETY: the caller supplies the original allocation and a valid size.
            unsafe { System.realloc(ptr, layout, size) }
        }
        unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
            // SAFETY: the allocation came from System with this layout.
            unsafe { System.dealloc(ptr, layout) }
        }
    }

    fn instructions() -> u64 {
        let mut out = std::mem::MaybeUninit::<libc::rusage_info_v4>::uninit();
        // SAFETY: flavor V4 requires exactly this output buffer, which lives
        // through the synchronous call and is read only on success.
        unsafe {
            assert_eq!(
                libc::proc_pid_rusage(
                    libc::getpid(),
                    libc::RUSAGE_INFO_V4,
                    out.as_mut_ptr().cast()
                ),
                0
            );
            out.assume_init().ri_instructions
        }
    }

    pub fn measure(run: impl FnOnce()) -> (u64, u64) {
        let start = instructions();
        let allocations = ALLOCS.get();
        run();
        (ALLOCS.get() - allocations, instructions() - start)
    }
}

#[test]
#[ignore = "100,000-symbol search timing"]
fn one_symbol_keystroke() {
    let reads = Arc::new(AtomicUsize::new(0));
    let runtime = Runtime::new();
    let names: Vec<_> = (0..100_000)
        .map(|i| format!("bank{}.signal{i:05}", i / 1000))
        .collect();
    let symbols = names
        .iter()
        .map(|name| (name.as_str(), name.as_str(), count()))
        .collect();
    let mut tab = tab(&runtime, target(&reads, symbols));
    let mut samples = Vec::with_capacity(12);
    let counts_only = std::env::var_os("VERLET_COUNTS_ONLY").is_some();
    for _ in 0..12 {
        tab.narrow("signal999".into(), Filter::All);
        let start = (!counts_only).then(Instant::now);
        #[cfg(target_os = "macos")]
        let total = costs::measure(|| tab.narrow("signal9999".into(), Filter::All));
        #[cfg(not(target_os = "macos"))]
        tab.narrow("signal9999".into(), Filter::All);
        if let Some(start) = start {
            samples.push(start.elapsed().as_micros());
        }
        assert_eq!(tab.browse.state.rows().len(), 10);
        #[cfg(target_os = "macos")]
        {
            // Repeat just the catalog traversal used in Browse::hits.
            let work = &tab.work;
            let matching = costs::measure(|| {
                std::hint::black_box(
                    work.tree_index()
                        .search_where("signal9999", 0..200, |at| work.matches(Filter::All, at)),
                );
            });
            eprintln!("query (allocations, instructions) {total:?} matching {matching:?}");
        }
    }
    assert_eq!(reads.load(Ordering::Relaxed), 0);
    samples.sort_unstable();
    if !samples.is_empty() {
        eprintln!("100000 symbols, query signal999 -> signal9999, microseconds {samples:?}");
    }
}
