//! The Peripherals branch over a simulated probe that has no firmware. The
//! image is the motor example with `TIM1` and `ADC1` declared.
use super::browse::TreeCommand;
use super::*;
use super::{
    browser::{Calls, board, window},
    service::with_service,
};
use crate::browse::Key;
use crate::{
    browse::{At, Filter, Item},
    peripherals::{Peripherals, Resource, Section},
    session::Remote,
};
use verlet_core::{
    probe::{AttachMode, ProbeMemory, SwdSpeed},
    stm32::{Associations, ProblemKind},
    tree::NodeRef,
};
use verlet_daemon::{Access, Attach, Client, Swd};

const H723: &str = "STM32H723VG";
const F407: &str = "STM32F407VG";

fn image(part: &str) -> verlet_core::elf::ElfIndex {
    let mut bytes = include_bytes!("../../../verlet-firmware/tests/fixtures/stm32.elf").to_vec();
    let from = format!("{H723}\"");
    let at = bytes
        .windows(from.len())
        .position(|w| w == from.as_bytes())
        .unwrap();
    bytes[at..at + part.len()].copy_from_slice(part.as_bytes());
    verlet_core::elf::ElfIndex::from_bytes(&bytes).unwrap()
}

/// The same image and chip, attached in this process or through a service.
fn session(service: Option<(&Client, Client)>, chip: &str, part: &str) -> crate::Session {
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let image = image(part);
    let signals: Vec<_> = image
        .firmware()
        .unwrap()
        .iter()
        .filter_map(|c| c.sdk_signal())
        .collect();
    let stm32 = image.stm32().clone();
    let probe = format!("1209:4853:peripherals-{n}").parse().unwrap();
    let (speed, mode) = (SwdSpeed::Auto, AttachMode::MemAp);
    if let Some((owner, desktop)) = service {
        let swd = Swd {
            target: "board".parse().unwrap(),
            chip: chip.into(),
            probe,
            speed,
            mode,
            signals,
            can: Default::default(),
        };
        let attached = owner
            .attach(Attach::Sdk(swd, stm32), Access::User, true)
            .unwrap();
        return verlet_client::wait(Remote::open(desktop, attached.id, false)).unwrap();
    }
    let layout = ProbeMemory::new(chip)
        .unwrap()
        .sdk_layout("board".parse().unwrap(), signals)
        .unwrap()
        .with_stm32(stm32);
    // The runtime owns the attachment. Keep it for the whole test process.
    let runtime = Box::leak(Box::new(Runtime::new()));
    let id = runtime
        .attach_mock_probe(layout, probe, speed, mode)
        .unwrap();
    runtime.client().open(id).unwrap().into()
}

fn tab(session: crate::Session) -> Tab {
    Tab::from_workspace(Workspace::empty(session).unwrap())
}

/// Label, depth and right-hand position of every row from Peripherals on.
fn rows(tab: &Tab) -> Vec<String> {
    let state = &tab.browse.state;
    let all: Vec<_> = (0..state.rows().len())
        .map(|i| {
            let node = state.rows().get_at(i).unwrap();
            let depth = std::iter::successors(node.parent.clone(), |key| {
                (0..state.rows().len())
                    .map(|i| state.rows().get_at(i).unwrap())
                    .find(|n| n.key == *key)?
                    .parent
                    .clone()
            })
            .count();
            format!("{}{}", "  ".repeat(depth), node.label)
        })
        .collect();
    let start = all.iter().position(|row| row == "Peripherals");
    start.map_or_else(Vec::new, |i| all[i..].to_vec())
}

fn key(tab: &Tab, at: &Resource) -> Key {
    (0..tab.browse.state.rows().len())
        .map(|i| tab.browse.state.rows().get_at(i).unwrap().key.clone())
        .find(|key| matches!(tab.browse.item(key), Some(Item::Resource { at: found, .. }) if found == at))
        .unwrap_or_else(|| panic!("no row {at:?}"))
}

fn fold(tab: &mut Tab, at: &Resource, open: bool) {
    let key = key(tab, at);
    super::browse::command(tab, TreeCommand::Expand(key, open));
}

fn pick(tab: &mut Tab, at: &Resource) {
    let key = key(tab, at);
    super::browse::command(tab, TreeCommand::Select(key));
}

fn tim1() -> Resource {
    Resource::Instance("TIM1".into())
}

fn speed() -> Resource {
    Resource::Metric("TIM1".into(), "speed".into())
}

/// The chip over a board that counts every sample, write and invocation. A
/// simulated probe has no such count.
fn counted(runtime: &Runtime, calls: &Calls) -> Tab {
    let session = super::browse::open(runtime, board(calls));
    let mut work = Workspace::empty(session).unwrap();
    work.peripherals = moved("USART1", "rx_noise", "motor.speed");
    // The key needs a u32 and the board has an f32. Only the owner checks it.
    Tab::from_workspace(work)
}

/// One declared metric, as another build of the firmware would name it.
fn moved(instance: &str, key: &str, signal: &str) -> Option<Box<Peripherals>> {
    let metrics = vec![(key.into(), signal.into())];
    let declared = Associations::new(vec![H723.into()], vec![(instance.into(), metrics)], vec![]);
    Peripherals::from_parts(H723, declared).map(Box::new)
}

fn parsed(tab: &Tab) -> usize {
    let peripherals = tab.work.peripherals.as_ref().unwrap();
    peripherals.description().unwrap().parsed_layouts()
}

#[test]
fn declared_peripherals_come_first_and_possible_routes_start_closed() {
    let mut tab = tab(session(None, H723, H723));
    assert_eq!(
        rows(&tab),
        [
            "Peripherals",
            "  ADC1",
            "    Possible routes",
            "    Interrupts",
            "    Registers",
            "  TIM1",
            "    speed",
            "    saturated",
            "    Possible routes",
            "    Interrupts",
            "    Registers",
            "  STM32H723VG",
        ]
    );
    assert_eq!(parsed(&tab), 0);
    fold(
        &mut tab,
        &Resource::Section("TIM1".into(), Section::Routes),
        true,
    );
    let listed = rows(&tab);
    assert!(listed.contains(&"      CH1 · PA8".into()), "{listed:?}");
    assert!(listed.contains(&"      CH1 · DMAMUX1".into()), "{listed:?}");
    assert_eq!(parsed(&tab), 0);
    fold(
        &mut tab,
        &Resource::Section("TIM1".into(), Section::Registers),
        true,
    );
    assert!(rows(&tab).contains(&"      CR1".into()));
    assert_eq!(parsed(&tab), 1);
    // The rest of the chip lists what the build does not declare.
    fold(&mut tab, &Resource::Chip, true);
    let listed = rows(&tab);
    assert_eq!(listed.iter().filter(|l| l.ends_with(" TIM1")).count(), 1);
    assert!(listed.contains(&"    USART1".into()));
    // Folding is a choice of its own and outlives a search.
    tab.narrow("usart3".into(), Filter::All);
    tab.narrow(String::new(), Filter::All);
    assert_eq!(rows(&tab), listed);
}

#[test]
fn a_metric_is_the_signal_it_names_with_one_slot_and_one_watch() {
    let mut desk = Desk::new(Arc::new(Runtime::new()), Pump::new(|| true).unwrap(), None).unwrap();
    desk.tabs.push(tab(session(None, H723, H723)));
    let signal = NodeRef::capability("motor.speed".parse().unwrap());
    pick(desk.active(), &speed());
    let slot = desk.active().selected.unwrap();
    assert_eq!(desk.active().work.signal_slot(&signal), Some(slot));
    let subject = desk.tabs[0].browse.subject(&desk.tabs[0].work);
    assert_eq!(subject, Some(signal.clone()));
    desk.active().rate = "50".into();
    desk.watch(slot, true);
    assert_eq!(desk.active().error, None);
    until(&mut desk, |w| w.rows[0].live.total >= 2);

    // The catalog row has the same slot. No second watch or chart starts.
    assert_eq!(desk.tabs[0].work.charts.list().len(), 1);
    desk.active().show(&signal);
    assert_eq!(desk.active().selected, Some(slot));
    assert_eq!(desk.active().rate, "50");
    let tab = desk.active();
    assert_eq!((tab.work.rows.len(), tab.work.charts.list().len()), (1, 1));

    // The catalog reloads and the driver moved. The watch does not notice.
    pick(tab, &speed());
    tab.refresh_catalog();
    assert_eq!(tab.browse.resource(), Some(&speed()));
    tab.work.peripherals = moved("TIM8", "speed", "motor.speed");
    tab.browse.refresh(&tab.work, &[]);
    assert_eq!(tab.browse.resource(), None);
    pick(tab, &Resource::Metric("TIM8".into(), "speed".into()));
    assert_eq!(tab.selected, Some(slot));
    assert!(tab.work.row(slot).unwrap().running());
    let total = tab.work.rows[0].live.total;
    assert_eq!(tab.work.charts.list().len(), 1);
    until(&mut desk, |w| w.rows[0].live.total > total);
}

#[test]
fn browsing_and_searching_resources_never_reads_the_target() {
    let (runtime, calls) = (Runtime::new(), Calls::default());
    let mut tab = counted(&runtime, &calls);
    fold(&mut tab, &Resource::Chip, true);
    for name in ["USART3", "ETH", "RCC"] {
        let instance = Resource::Instance(name.into());
        fold(&mut tab, &instance, true);
        for section in tab.work.peripherals.as_ref().unwrap().children(&instance) {
            fold(&mut tab, &section, true);
            let last = tab.work.peripherals.as_ref().unwrap().children(&section);
            pick(&mut tab, last.last().unwrap());
            assert_eq!(tab.selected, None);
        }
    }
    for query in ["usart1.isr", "pa10", "motor", "e"] {
        tab.narrow(query.into(), Filter::All);
    }
    tab.narrow(String::new(), Filter::All);
    let metric = Resource::Metric("USART1".into(), "rx_noise".into());
    pick(&mut tab, &metric);
    assert!(tab.selected.is_some() && tab.work.rows.is_empty());
    assert_eq!(calls.all(), [0; 3]);
    let speed = "motor.speed".parse().unwrap();
    verlet_client::wait(tab.work.session.read_selected(&speed, &[])).unwrap();
    assert_eq!(calls.all(), [1, 0, 0]);
}

#[test]
fn search_puts_catalog_results_first_and_pages_the_chip() {
    let mut tab = tab(session(None, H723, H723));
    tab.narrow("motor.speed".into(), Filter::All);
    // The signal itself is the first match. Its metric is listed below.
    assert!(matches!(tab.browse.selected(), Some(NodeRef::Value { .. })));
    assert_eq!(rows(&tab), ["Peripherals", "  TIM1", "    speed"]);

    tab.narrow("usart1.isr".into(), Filter::All);
    assert_eq!(
        rows(&tab),
        [
            "Peripherals",
            "  STM32H723VG",
            "    USART1",
            "      Registers",
            "        ISR",
        ]
    );
    let hint = |tab: &Tab, register: &str| {
        let at = Resource::Register("USART1".into(), register.into());
        let Some(Item::Resource { hint, .. }) = tab.browse.item(&key(tab, &at)) else {
            panic!("a register")
        };
        hint.clone()
    };
    assert_eq!(hint(&tab, "ISR"), None);
    tab.narrow("usart1.isr.ore".into(), Filter::All);
    assert_eq!(hint(&tab, "ISR").as_deref(), Some("ORE"));
    // Only the chip matches, so the first match is there.
    assert!(matches!(
        tab.browse.resource(),
        Some(Resource::Register(..))
    ));

    let results = |tab: &Tab| {
        (0..tab.browse.state.rows().len())
            .filter(|&i| {
                let key = &tab.browse.state.rows().get_at(i).unwrap().key;
                matches!(
                    tab.browse.item(key),
                    Some(Item::Resource { found: true, .. })
                )
            })
            .count()
    };
    tab.narrow("gpio".into(), Filter::All);
    let first = results(&tab);
    let more = (0..tab.browse.state.rows().len())
        .map(|i| tab.browse.state.rows().get_at(i).unwrap().key.clone())
        .find(|key| tab.browse.item(key) == Some(&Item::MoreResources))
        .unwrap();
    super::browse::command(&mut tab, TreeCommand::Select(more));
    assert!(results(&tab) > first);
    assert!(tab.browse.resource().is_some());

    // The other filters list values and actions only.
    for filter in [Filter::Signals, Filter::Parameters, Filter::Session] {
        tab.narrow(String::new(), filter);
        assert!(rows(&tab).is_empty(), "{filter:?}");
    }
    // A resource chosen before a filter comes back with it.
    tab.narrow(String::new(), Filter::All);
    pick(&mut tab, &tim1());
    tab.narrow(String::new(), Filter::Signals);
    tab.narrow(String::new(), Filter::All);
    assert_eq!(tab.browse.chosen(), Some(&At::Resource(tim1())));
    assert_eq!(tab.browse.resource(), Some(&tim1()));
}

#[test]
fn unknown_and_mismatched_parts_leave_the_signals_alone() {
    // No description of the part: names without routes.
    let bare = tab(session(None, F407, F407));
    assert_eq!(
        rows(&bare),
        [
            "Peripherals",
            "  ADC1",
            "  TIM1",
            "    speed",
            "    saturated"
        ]
    );
    // The image is for another part. Its declarations do not apply.
    let mut other = tab(session(None, H723, F407));
    assert_eq!(
        rows(&other),
        ["Peripherals", "  STM32F407VG", "  STM32H723VG"]
    );
    let peripherals = other.work.peripherals.as_ref().unwrap();
    assert_eq!(
        peripherals.problem(0).unwrap().kind,
        ProblemKind::PartMismatch
    );
    for tab in [&bare, &other] {
        let ids: Vec<_> = tab
            .work
            .session
            .discovery()
            .map(|(c, _)| c.id.to_string())
            .collect();
        assert_eq!(ids, ["motor.kp", "motor.saturated", "motor.speed"]);
    }
    pick(&mut other, &Resource::Problem(0));
    assert_eq!(other.selected, None);

    // A session without a chip has no such branch.
    let runtime = Runtime::new();
    let mock = super::browse::open(&runtime, verlet_core::demo::target().unwrap());
    assert!(rows(&tab(mock.into())).is_empty());
}

#[test]
fn a_shared_session_lists_what_a_local_one_does() {
    with_service(|owner, desktop| {
        let local = |part| tab(session(None, H723, part));
        let shared = tab(session(Some((&owner, desktop)), H723, H723));
        let other = local(F407);
        let local = local(H723);
        assert_eq!(rows(&shared), rows(&local));
        assert_eq!(shared.work.session.stm32(), local.work.session.stm32());
        assert_ne!(rows(&shared), rows(&other));
    });
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_peripherals_show_metadata_and_the_controls_of_a_linked_signal() {
    let (runtime, calls) = (Arc::new(Runtime::new()), Calls::default());
    let mut desk = Desk::new(runtime.clone(), Pump::new(|| true).unwrap(), None).unwrap();
    desk.tabs.push(counted(&runtime, &calls));
    let mut ui = window(desk);
    let metric = Resource::Metric("USART1".into(), "rx_noise".into());
    let click = |ui: &mut TestUi<Desk, rxui::render::engine::Engine>, at: Resource| {
        let key = ui.read(|d| key(&d.tabs[0], &at));
        ui.click(Find::key(key));
        ui.settle();
        let details = Find::key("details");
        row_texts(ui, details).join("\n")
    };
    let open = |ui: &mut TestUi<Desk, rxui::render::engine::Engine>, at: Resource| {
        ui.update(|desk, cx| {
            fold(desk.active(), &at, true);
            cx.notify();
        });
        ui.settle();
    };

    let search = |ui: &mut TestUi<Desk, rxui::render::engine::Engine>, text: &str| {
        ui.update(|desk, cx| {
            cx.notify();
            desk.active().narrow(text.into(), Filter::All);
        });
        ui.settle();
    };

    frame(&mut ui, "peripherals", [1180, 780]);
    // A search brings the branch to the top.
    search(&mut ui, "usart1");
    assert!(click(&mut ui, Resource::Root).contains("stm32-metapac"));
    // A search opens the matching branches. Clicking their names folds them.
    let root_key = ui.read(|d| key(&d.tabs[0], &Resource::Root));
    assert!(!ui.read(|d| d.tabs[0].browse.state.is_open(&root_key)));
    click(&mut ui, Resource::Root);
    let instance = Resource::Instance("USART1".into());
    assert!(click(&mut ui, instance.clone()).contains("0x40011000"));
    open(&mut ui, instance);
    for section in [Section::Registers, Section::Interrupts, Section::Routes] {
        open(&mut ui, Resource::Section("USART1".into(), section));
    }
    let text = click(&mut ui, Resource::Pin("USART1".into(), 0));
    assert!(text.contains("Possible route"), "{text}");
    for control in ["read", "watch", "plot"] {
        assert!(!ui.has(Find::key(control)), "{control}");
    }
    frame(&mut ui, "peripherals-route", [1180, 780]);
    let text = click(&mut ui, metric.clone());
    assert!(text.contains("motor.speed"), "{text}");
    assert_eq!(calls.all(), [0; 3]);
    frame(&mut ui, "peripherals-metric", [1180, 780]);

    // Watching from here is the ordinary watch of the signal.
    ui.click(Find::key("watch"));
    ui.settle();
    let slot = ui.read(|d| d.tabs[0].selected);
    assert_eq!(
        ui.read(|d| d.tabs[0]
            .work
            .rows
            .iter()
            .map(|r| r.node)
            .collect::<Vec<_>>()),
        [slot.unwrap()]
    );
    assert_eq!(
        ui.read(|d| d.tabs[0].browse.resource().cloned()),
        Some(metric)
    );

    search(&mut ui, "usart1.cr1");
    let mut text = click(&mut ui, Resource::Register("USART1".into(), "CR1".into()));
    // TestUi only returns visible labels. Read the next register fields too.
    let middle = ui.find(Find::key("details")).center();
    ui.window().pointer_moved(middle);
    ui.window().wheel([0., 140.]);
    ui.settle();
    text.push_str(&row_texts(&mut ui, Find::key("details")).join("\n"));
    assert!(
        text.contains("Layout only") && text.contains("RXNEIE"),
        "{text}"
    );
    assert!(!ui.has(Find::key("read")));
    frame(&mut ui, "peripherals-register", [1180, 780]);
}
