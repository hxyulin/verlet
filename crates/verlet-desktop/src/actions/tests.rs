use super::*;
use verlet_core::{SessionFacts, TraceAccess};

fn actions(facts: SessionFacts) -> Actions {
    facts.actions().into()
}

fn rtt(access: RttAccess) -> Actions {
    actions(SessionFacts {
        rtt: Some(access),
        ..SessionFacts::default()
    })
}

fn blocked(control: Control) -> String {
    match control {
        Control::Blocked(reason) => reason,
        other => panic!("expected a blocked control, got {other:?}"),
    }
}

#[test]
fn start_needs_a_live_session_a_willing_owner_and_valid_inputs() {
    let busy = Availability::Blocked("held".into());
    let refused = Availability::Unsupported("missing".into());
    // Only an attempt can check an unknown action.
    for ready in [Availability::Unknown, Availability::Available] {
        assert_eq!(control(false, true, &ready, Ok(())), Control::Start);
        assert_eq!(
            control(false, true, &ready, Err("input".into())),
            Control::Blocked("input".into())
        );
        assert_eq!(
            control(false, false, &ready, Ok(())),
            Control::Blocked(DISCONNECTED.into())
        );
    }
    // The owner's reason comes before this client's own inputs.
    assert_eq!(
        control(false, true, &busy, Err("input".into())),
        Control::Blocked("held".into())
    );
    assert_eq!(
        control(false, true, &refused, Ok(())),
        Control::Blocked("missing".into())
    );
    // The reader that holds the resource can always stop.
    for ready in [Availability::Unknown, busy, refused] {
        for connected in [true, false] {
            assert_eq!(
                control(true, connected, &ready, Err("input".into())),
                Control::Stop
            );
        }
    }
}

#[test]
fn console_start_follows_the_channel_in_the_input() {
    let mut console = Console::new(0x2000_0000, None, None);
    // An old daemon reports an address and no action.
    assert_eq!(console.control(true, &Actions::default()), Control::Start);
    let fresh = rtt(RttAccess::unchecked());
    assert_eq!(console.readiness(&fresh), Availability::Unknown);
    assert_eq!(console.control(true, &fresh), Control::Start);
    assert_eq!(blocked(console.control(false, &fresh)), DISCONNECTED);

    // Two channels exist. A read validated 0 and left 1 uncertain.
    let seen = rtt(RttAccess::observed(Some(2), [0], [1]).unwrap());
    assert_eq!(console.readiness(&seen), Availability::Available);
    assert_eq!(console.control(true, &seen), Control::Start);
    console.channel = " 1 ".into();
    assert!(blocked(console.control(true, &seen)).contains("Reattach"));
    console.channel = "2".into();
    assert_eq!(
        blocked(console.control(true, &seen)),
        "The firmware has RTT up channels 0 to 1"
    );
    for input in ["32", "-1", "", "up"] {
        console.channel = input.into();
        assert_eq!(console.readiness(&seen), Availability::Unknown);
        assert_eq!(
            blocked(console.control(true, &seen)),
            "Enter an up channel from 0 to 31"
        );
    }

    // A decoder is this client's own prerequisite.
    console.channel = "0".into();
    console.format = Format::Defmt;
    assert_eq!(
        blocked(console.control(true, &seen)),
        "Choose the running firmware ELF for defmt"
    );
    console.format = Format::Hex;
    assert_eq!(console.control(true, &seen), Control::Start);

    // A block on the route covers every channel.
    let waiting = actions(SessionFacts {
        rtt: Some(RttAccess::observed(Some(2), [0], []).unwrap()),
        firmware: Some(false),
        ..SessionFacts::default()
    });
    assert!(blocked(console.control(true, &waiting)).contains("identity"));
    assert!(blocked(console.control(true, &rtt(RttAccess::disabled()))).contains("RTT is off"));
}

#[test]
fn map_lists_the_catalog_then_the_actions_the_owner_reports() {
    let mut desk = crate::tests::demo_desk();
    let tab = desk.active();
    let entries = |tab: &Tab, actions: &Actions| {
        tab.session_map(actions)
            .iter()
            .map(|r| r.entry)
            .collect::<Vec<_>>()
    };
    // A mock target has no attachment to act on.
    let none = tab.work.session.actions();
    assert_eq!(none, Actions::default());
    let catalog = entries(tab, &none);
    assert_eq!(catalog[0], Entry::Signals);
    assert!(
        catalog
            .iter()
            .all(|e| matches!(e, Entry::Signals | Entry::Parameters))
    );

    let all = actions(SessionFacts {
        rtt: Some(RttAccess::disabled()),
        trace: Some(TraceAccess::new(Some(true), true)),
        probe: true,
        link: true,
        firmware: Some(true),
        serial_baud: None,
        closed: false,
    });
    assert_eq!(
        entries(tab, &all)[catalog.len()..],
        [
            Entry::Console,
            Entry::Tasks,
            Entry::Probe,
            Entry::Link,
            Entry::Firmware
        ]
    );
    let row = |entry| {
        tab.session_map(&all)
            .into_iter()
            .find(|r| r.entry == entry)
            .unwrap()
    };
    // The probe was opened without RTT, so there is no console to open.
    assert_eq!(
        (
            row(Entry::Console).summary.as_str(),
            row(Entry::Console).tone
        ),
        ("RTT up · blocked", Tone::Warn)
    );
    let console = tab.session_detail(Entry::Console, &all);
    assert!(console.refusal.unwrap().contains("Reattach the probe"));
    assert_eq!(console.open, None);
    // Another client holds the trace. A local session cannot read one anyway.
    assert_eq!(row(Entry::Tasks).summary, "Blocked");
    let tasks = tab.session_detail(Entry::Tasks, &all);
    assert!(tasks.refusal.unwrap().contains("Another reader"));
    assert_eq!(tasks.open, None);

    let signals = tab.session_detail(Entry::Signals, &none);
    assert_eq!(signals.open, Some("Browse signals"));
    tab.map.show = true;
    tab.open_entry(Entry::Signals);
    assert!(!tab.map.show && !tab.parameters.show);

    // A closed session keeps its last diagnostics and says they are old.
    tab.connected = false;
    let probe = tab.session_detail(Entry::Probe, &all);
    assert!(probe.refusal.unwrap().starts_with("Disconnected"));
    assert_eq!(
        tab.session_detail(Entry::Tasks, &all).refusal.as_deref(),
        Some(DISCONNECTED)
    );
}
