use super::inspect::hex_dump;
use super::*;
use std::path::PathBuf;
use verlet_core::probe::board::Board;
use web_time::{Duration, Instant};

fn setup(tool: Tool) -> Setup {
    let mut s = Setup {
        chip: "STM32H723VG".into(),
        page: ConnectionPage::Tools,
        ..Setup::default()
    };
    s.refresh(vec!["1234:5678:bench".parse().unwrap()]);
    s.tools.tool = tool;
    s
}

fn prepare(setup: &Setup) -> Result<Plan, String> {
    verlet_client::wait(setup.board_request().unwrap().prepare(None))
}

#[test]
fn repeat_flash_is_scoped_to_the_probe_image_and_erase_plan() {
    let dir = tempfile::tempdir().unwrap();
    let settings = dir.path().join("desktop.json");
    let mut desk = crate::tests::demo_desk();
    desk.prefs = crate::preferences::Preferences::read(settings.clone());
    let mut s = setup(Tool::Flash);
    let path =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../verlet-core/tests/fixtures/elf/app.elf");
    s.install(Arc::new(Image::indexed(path).unwrap()));
    desk.setup = Some(s);
    let destination = desk.flash_destination().unwrap();
    let board = Board::new("STM32H723VG").unwrap();
    let image = |size| {
        let mut data = vec![0; size];
        data[..4].copy_from_slice(&0x20020000u32.to_le_bytes());
        data[4..8].copy_from_slice(&0x08000011u32.to_le_bytes());
        board.plan_segments(vec![(0x08000000, data)]).unwrap()
    };
    let shortcut = |plan| FlashShortcut::new(destination.clone(), &plan);
    desk.prefs.flash_shortcut = Some(shortcut(image(64)).unwrap());
    desk.prefs.save();
    desk.prefs = crate::preferences::Preferences::read(settings);
    assert!(desk.offers_flash_shortcut());
    assert_eq!(desk.prefs.flash_shortcut, shortcut(image(512)));
    assert_ne!(desk.prefs.flash_shortcut, shortcut(image(131073)));
    let broken = board
        .plan_segments(vec![(0x08000000, vec![0; 64])])
        .unwrap();
    assert!(shortcut(broken).is_none());
    desk.setup
        .as_mut()
        .unwrap()
        .refresh(vec!["1234:5678:other".parse().unwrap()]);
    desk.setup.as_mut().unwrap().selected = Some(0);
    assert!(!desk.offers_flash_shortcut());
    desk.setup
        .as_mut()
        .unwrap()
        .refresh(vec!["1234:5678".parse().unwrap()]);
    desk.setup.as_mut().unwrap().selected = Some(0);
    assert!(desk.flash_destination().is_none());
    desk.setup.as_mut().unwrap().tools.mock = Some(MockBoard::new().unwrap());
    assert!(!desk.offers_flash_shortcut());
}

#[test]
fn reject_rebuilt_image_before_review() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("app.elf");
    let source =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../verlet-firmware/tests/fixtures/swd.elf");
    std::fs::copy(&source, &path).unwrap();
    let image = Image::indexed(path.clone()).unwrap();
    assert_eq!(
        image.reviewed_bytes().unwrap(),
        std::fs::read(source).unwrap()
    );
    std::fs::write(&path, b"new build").unwrap();
    assert!(image.reviewed_bytes().unwrap_err().contains("ELF changed"));
}

#[test]
fn require_a_valid_request_and_check_the_whole_memory_range() {
    let mut s = setup(Tool::Memory);
    s.tools.address = "0xFFFFFFFE".into();
    for length in ["0", "3", "4097", "-1", "N"] {
        s.tools.length = length.into();
        assert!(s.board_request().is_err());
    }
    s.tools.length = "2".into();
    assert!(s.board_request().is_ok());
    s.page = ConnectionPage::Swd;
    assert!(s.board_request().is_err());
    for tool in [Tool::Flash, Tool::Verify, Tool::Backtrace] {
        assert!(setup(tool).board_request().is_err());
    }
    assert_eq!(
        hex_dump(0x20000003, &[0, 0xAB, 0xFF]),
        "20000003   00 AB FF"
    );
    assert!(hex_dump(0x20000003, &[1; 17]).ends_with("\n20000013   01"));
}

#[test]
fn cancelling_a_review_discards_the_operation() {
    let mut s = setup(Tool::Reset);
    s.tools.phase = Phase::Review(Plan {
        flash: None,
        summary: String::new(),
        effect: String::new(),
        execute: Box::new(|_| panic!("no user confirmation")),
    });
    assert!(s.board_request().is_err());
    s.tools.phase = Phase::Edit;
    assert!(s.take_plan(Arc::default()).is_none());
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_board_review_runs_only_the_confirmed_action() {
    use rxui::{TestUi, drawing::GraphicsContext};
    let graphics = pollster::block_on(GraphicsContext::headless()).unwrap();
    let mut desk = Desk::new(
        Arc::new(verlet_core::Runtime::new()),
        crate::reader::Pump::new(|| true).unwrap(),
        None,
    )
    .unwrap();
    let mut s = setup(Tool::Flash);
    let image =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../verlet-core/tests/fixtures/elf/app.elf");
    s.install(Arc::new(Image::indexed(image).unwrap()));
    s.page = ConnectionPage::Swd;
    desk.setup = Some(s);
    let size = [960, 660];
    let mut ui = TestUi::new(&graphics, size, desk).unwrap();
    ui.runtime()
        .configure_tasks(
            Arc::new(rxui::ThreadPoolExecutor::new(1, 1).unwrap()),
            || {},
        )
        .unwrap();
    ui.painter_mut().fonts_mut().load_system_fonts();
    ui.parts().1.set_theme(crate::view::themes().dark).unwrap();
    ui.render().unwrap();
    assert!(ui.click("transport-tools").unwrap());
    crate::tests::frame(&mut ui, "board-tools", size);
    assert!(ui.element("board-confirm").unwrap().is_none());
    assert!(ui.click("board-review").unwrap());
    fn finish(ui: &mut TestUi<Desk>) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while ui.runtime().pending_tasks() > 0 {
            ui.runtime().poll_tasks();
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(2));
        }
    }
    finish(&mut ui);
    crate::tests::frame(&mut ui, "board-review", size);
    let root = ui.entity().clone();
    ui.runtime().update(|cx| {
        root.update(cx, |desk, _| {
            let s = desk.setup.as_mut().unwrap();
            let Phase::Review(plan) = &mut s.tools.phase else {
                panic!("review failed: {:?}", s.error)
            };
            assert!(plan.summary.contains("STM32H723VG") && plan.summary.contains("bench"));
            assert!(plan.summary.contains("0x08000000") && plan.summary.contains("Erase   131072"));
            assert!(plan.effect.contains("bootloader"));
            // Never let a UI test touch USB, even on a bench with a probe.
            plan.execute = Box::new(|mut progress| {
                Box::pin(async move {
                    progress("Working".into());
                    Outcome {
                        result: Ok("Verified".into()),
                        ended: false,
                    }
                })
            });
        })
    });
    assert!(ui.click("board-confirm").unwrap());
    ui.runtime().update(|cx| {
        root.update(cx, |desk, _| {
            assert_eq!(desk.board_close_response(), CloseResponse::KeepOpen);
            desk.dismiss_picker();
            assert!(
                desk.setup
                    .as_mut()
                    .unwrap()
                    .take_plan(Arc::default())
                    .is_none()
            );
        })
    });
    finish(&mut ui);
    assert!(ui.read(
        |d| matches!(&d.setup.as_ref().unwrap().tools.phase,Phase::Finished(Ok(s)) if s=="Verified")
    ));
    assert_eq!(ui.read(Desk::board_close_response), CloseResponse::Close);
    assert!(ui.click("board-swd").unwrap());
    assert!(ui.read(|d| {
        d.setup.as_ref().is_some_and(|s| {
            s.page == ConnectionPage::Swd
                && s.selected == Some(0)
                && s.chip == "STM32H723VG"
                && s.image.is_some()
        })
    }));
}

#[test]
fn read_only_reviews_do_not_claim_they_will_halt() {
    for tool in [
        Tool::Memory,
        Tool::Faults,
        Tool::Verify,
        Tool::Inspect,
        Tool::Backtrace,
    ] {
        let mut s = setup(tool);
        s.tools.address = "0x20000000".into();
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../verlet-core/tests/fixtures/elf/app.elf");
        s.install(Arc::new(Image::indexed(path).unwrap()));
        let plan = prepare(&s).unwrap();
        assert_eq!(
            plan.effect.contains("Halts"),
            matches!(tool, Tool::Inspect | Tool::Backtrace)
        );
    }
}

#[test]
fn resolve_register_and_review_side_effects_before_opening_the_probe() {
    let mut s = setup(Tool::Register);
    s.tools.register = "USART1.CR1".into();
    let plan = prepare(&s).unwrap();
    assert!(plan.summary.contains("0x40011000"));
    assert!(plan.effect.contains("FIFO"));
    for name in [
        "USART1",
        "USART1.not_a_register",
        "GPIOA.AFR[2]",
        "GPIOA.BSRR",
    ] {
        s.tools.register = name.into();
        assert!(prepare(&s).is_err(), "{name}");
    }
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_mock_board_reviews_and_executes_without_a_probe() {
    use crate::tests::{finish, frame};
    use rxui::{TestUi, drawing::GraphicsContext};
    let graphics = pollster::block_on(GraphicsContext::headless()).unwrap();
    let mut desk = crate::tests::demo_desk();
    crate::tests::until(&mut desk, |w| {
        w.rows.iter().all(|r| r.live.events.len() > 100)
    });
    let size = [960, 660];
    let mut ui = TestUi::new(&graphics, size, desk).unwrap();
    ui.runtime()
        .configure_tasks(
            Arc::new(rxui::ThreadPoolExecutor::new(1, 1).unwrap()),
            || {},
        )
        .unwrap();
    ui.painter_mut().fonts_mut().load_system_fonts();
    ui.parts().1.set_theme(crate::view::themes().dark).unwrap();
    ui.render().unwrap();
    assert!(ui.click("open-menu").unwrap());
    ui.render().unwrap();
    assert!(ui.click("new-mock-board").unwrap());
    finish(&mut ui);
    frame(&mut ui, "mock-tools", size);
    assert!(ui.element("transport-swd").unwrap().is_none());
    let root = ui.entity().clone();
    for (tool, name, expected) in [
        (Tool::Backtrace, "trace", "divide"),
        (Tool::Faults, "fault", "DIVBYZERO"),
        (Tool::Register, "register", "0x0000000D"),
        (Tool::Memory, "memory", "24000FC8"),
        (Tool::ResetHalt, "halt", "Halted"),
        (Tool::Inspect, "core", "Already halted"),
        (Tool::Run, "run", "Running"),
        (Tool::Reset, "reset", "Running"),
        (Tool::Flash, "flash", "Flashed and verified"),
        (Tool::Verify, "verify", "Verified"),
    ] {
        ui.runtime().update(|cx| {
            root.update(cx, |desk, _| {
                let s = desk.setup.as_mut().unwrap();
                assert!(s.tools.simulated() && s.probes.is_empty() && s.selected.is_none());
                s.tools.tool = tool;
            })
        });
        ui.render().unwrap();
        assert!(ui.click("board-review").unwrap());
        finish(&mut ui);
        frame(&mut ui, &format!("mock-{name}-review"), size);
        assert!(ui.click("board-confirm").unwrap(), "{name}");
        finish(&mut ui);
        frame(&mut ui, &format!("mock-{name}"), size);
        ui.read(|desk| {
            let Phase::Finished(result) = &desk.setup.as_ref().unwrap().tools.phase else {
                panic!("{name}")
            };
            assert!(result.as_ref().unwrap().contains(expected), "{result:?}");
        });
        assert!(ui.element("board-swd").unwrap().is_none());
        assert!(ui.click("board-back").unwrap());
        ui.render().unwrap();
    }
    assert!(ui.click("board-demo").unwrap());
    finish(&mut ui);
    assert!(ui.read(|d| d.setup.as_ref().unwrap().tools.tool == Tool::Backtrace));
}

#[test]
fn live_mock_reviews_stay_on_one_board_and_record_only_confirmed_captures() {
    let runtime = Arc::new(verlet_core::Runtime::new());
    let mut desk = Desk::new(
        runtime.clone(),
        crate::reader::Pump::new(|| true).unwrap(),
        None,
    )
    .unwrap();
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs/examples/mock/h723.toml");
    let mut work = crate::mock_profile::attach(&runtime, &path).unwrap();
    let at = verlet_core::tree::NodeRef::capability("motor.speed".parse().unwrap());
    let i = work.ensure_signal(&at).unwrap();
    work.watch(i, verlet_core::WatchOptions::new(100), true, &desk.pump)
        .unwrap();
    let Session::Local(session) = &work.session else {
        unreachable!()
    };
    let mut journal = session.diagnostics();
    desk.add_tab(crate::Tab::from_workspace(work));
    desk.open_session_board(None);
    let setup = desk.setup.as_mut().unwrap();
    assert!(setup.tools.simulated() && setup.probes.is_empty());
    assert!(prepare(setup).unwrap().summary.contains("Simulated"));
    assert!(journal.poll().is_none());

    let folder = tempfile::tempdir().unwrap();
    desk.media.job =
        Some(crate::media::Job::start(&desk.tabs[0], folder.path().join("live.mcap")).unwrap());
    for tool in [Tool::Flash, Tool::Reset, Tool::ResetHalt] {
        desk.setup.as_mut().unwrap().tools.tool = tool;
        assert!(
            desk.validate_live_action()
                .unwrap_err()
                .contains("recording")
        );
    }
    desk.setup.as_mut().unwrap().tools.tool = Tool::Backtrace;
    desk.validate_live_action().unwrap();
    let mut job = desk.media.job.take().unwrap();
    job.stop();
    job.join().unwrap();

    let s = desk.setup.as_mut().unwrap();
    for (tool, expected) in [
        (Tool::Backtrace, "divide"),
        (Tool::Faults, "DIVBYZERO"),
        (Tool::Memory, "24000FC8"),
        (Tool::Register, "0x0000000D"),
        (Tool::ResetHalt, "Halted"),
        (Tool::Inspect, "Already halted"),
        (Tool::Run, "Running"),
        (Tool::Flash, "Flashed and verified"),
        (Tool::Verify, "Verified"),
    ] {
        s.tools.tool = tool;
        let plan = prepare(s).unwrap();
        let Outcome { result, ended } = verlet_client::wait((plan.execute)(Box::new(|_| {})));
        let text = result.unwrap();
        assert!(!ended && text.contains(expected), "{tool:?}: {text}");
        assert_eq!(
            journal.poll().is_some(),
            matches!(tool, Tool::Backtrace | Tool::Faults | Tool::Inspect)
        );
        assert!(journal.poll().is_none());
    }
    crate::tests::until(&mut desk, |w| w.rows[0].live.total > 0);
}

#[test]
#[ignore = "requires a GPU adapter and system fonts"]
fn native_status_bar_opens_the_live_session_without_a_probe_picker() {
    use crate::tests::{finish, frame};
    use rxui::{TestUi, drawing::GraphicsContext};
    let graphics = pollster::block_on(GraphicsContext::headless()).unwrap();
    let mut desk = Desk::new(
        Arc::new(verlet_core::Runtime::new()),
        crate::reader::Pump::new(|| true).unwrap(),
        None,
    )
    .unwrap();
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs/examples/mock/h723.toml");
    let work = crate::mock_profile::attach(&desk.runtime, &path).unwrap();
    let id = work.id;
    desk.add_tab(crate::Tab::from_workspace(work));
    let size = [960, 660];
    let mut ui = TestUi::new(&graphics, size, desk).unwrap();
    ui.runtime()
        .configure_tasks(
            Arc::new(rxui::ThreadPoolExecutor::new(1, 1).unwrap()),
            || {},
        )
        .unwrap();
    ui.painter_mut().fonts_mut().load_system_fonts();
    ui.parts().1.set_theme(crate::view::themes().dark).unwrap();
    ui.render().unwrap();
    for key in [
        "board-reset",
        "board-reset-halt",
        "board-run",
        "board-faults",
        "board-inspect",
    ] {
        assert!(ui.click("board-menu").unwrap());
        assert!(ui.click(key).unwrap());
        finish(&mut ui);
        ui.render().unwrap();
        assert!(ui.element("board-review").unwrap().is_none());
        assert!(ui.element("board-confirm").unwrap().is_some(), "{key}");
        assert!(ui.click("board-cancel").unwrap());
        assert!(ui.read(|d| d.setup.is_none() && d.tabs[0].connected));
    }
    assert!(ui.click("board-menu").unwrap());
    assert!(ui.click("board-backtrace").unwrap());
    frame(&mut ui, "live-board", size);
    assert!(ui.element("transport-swd").unwrap().is_none());
    assert!(ui.element("board-demo").unwrap().is_none());
    assert!(ui.click("board-review").unwrap());
    finish(&mut ui);
    ui.render().unwrap();
    assert!(ui.click("board-confirm").unwrap());
    finish(&mut ui);
    frame(&mut ui, "live-trace", size);
    ui.read(|desk| {
        let s = &desk.setup.as_ref().unwrap().tools;
        assert_eq!(s.live.as_ref().unwrap().id(), Some(id));
        assert!(matches!(&s.phase,Phase::Finished(Ok(text)) if text.contains("divide")));
    });
    assert!(ui.click("board-close").unwrap());
    assert!(ui.read(|d| d.setup.is_none() && d.tabs[0].connected && d.tabs[0].work.id == id));
}

#[test]
#[ignore = "builds the H723 example with the installed Arm toolchain and requires a GPU"]
fn native_build_review_and_flash_on_the_mock_board() {
    use rxui::{TestUi, drawing::GraphicsContext};
    fn settle(ui: &mut TestUi<Desk>) {
        let deadline = Instant::now() + Duration::from_secs(120);
        while ui.runtime().pending_tasks() > 0 {
            ui.runtime().poll_tasks();
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(5));
        }
        ui.render().unwrap();
    }
    let graphics = pollster::block_on(GraphicsContext::headless()).unwrap();
    let mut desk = crate::tests::demo_desk();
    let mut setup = Setup {
        page: ConnectionPage::Tools,
        chip: MockBoard::CHIP.into(),
        ..Setup::default()
    };
    setup.tools.mock = Some(MockBoard::new().unwrap());
    setup.tools.tool = Tool::Flash;
    desk.setup = Some(setup);
    let size = [960, 660];
    let mut ui = TestUi::new(&graphics, size, desk).unwrap();
    ui.runtime()
        .configure_tasks(
            Arc::new(rxui::ThreadPoolExecutor::new(1, 1).unwrap()),
            || {},
        )
        .unwrap();
    ui.painter_mut().fonts_mut().load_system_fonts();
    ui.parts().1.set_theme(crate::view::themes().dark).unwrap();
    ui.render().unwrap();
    assert!(ui.click("open-build").unwrap());
    let root = ui.entity().clone();
    let project = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../verlet-firmware/examples/h723")
        .canonicalize()
        .unwrap();
    ui.runtime()
        .update(|cx| root.update(cx, |desk, cx| desk.discover_project(project, cx)));
    settle(&mut ui);
    ui.runtime().update(|cx| {
        root.update(cx, |desk, _| {
            let s = desk.setup.as_mut().unwrap();
            let recipe = &mut s.build.as_mut().unwrap().recipe;
            assert_eq!(
                recipe.binary().map(|b| b.bin.as_str()),
                Some("h723"),
                "{:?}",
                s.error
            );
            recipe.options.profile = "release".into();
            recipe.options.locked = true;
        })
    });
    crate::tests::frame(&mut ui, "cargo-form", size);
    assert!(ui.click("build-firmware").unwrap());
    settle(&mut ui);
    let hash = ui.read(|desk| {
        let s = desk.setup.as_ref().unwrap();
        assert!(
            s.build.is_none() && s.tools.editing() && s.tools.simulated(),
            "{:?}",
            s.error
        );
        s.image.as_ref().unwrap().index.artifact().fingerprint()
    });
    crate::tests::frame(&mut ui, "cargo-built", size);
    assert!(ui.element("board-repeat").unwrap().is_none());
    assert!(ui.click("board-review").unwrap());
    settle(&mut ui);
    assert!(ui.click("flash-remember").unwrap());
    assert!(ui.click("board-back").unwrap());
    ui.render().unwrap();
    assert!(!ui.read(|desk| desk.offers_flash_shortcut()));
    assert!(ui.click("board-review").unwrap());
    settle(&mut ui);
    assert!(ui.click("flash-details").unwrap());
    assert!(ui.click("flash-remember").unwrap());
    assert!(ui.click("board-confirm").unwrap());
    settle(&mut ui);
    assert!(ui.read(|desk| desk.offers_flash_shortcut()));
    assert!(ui.click("board-back").unwrap());
    ui.render().unwrap();
    assert!(ui.click("board-repeat").unwrap());
    settle(&mut ui);
    ui.read(|desk|{
        assert!(matches!(&desk.setup.as_ref().unwrap().tools.phase,Phase::Finished(Ok(s)) if s.contains("Flashed and verified")));
    });
    assert!(ui.click("board-back").unwrap());
    ui.render().unwrap();
    assert!(ui.click("open-build").unwrap());
    ui.runtime().update(|cx| {
        root.update(cx, |desk, _| {
            let form = desk.setup.as_mut().unwrap().build.as_mut().unwrap();
            assert_eq!(form.recipe.options.profile, "release");
            form.recipe.options.features = "not-a-feature".into();
        })
    });
    ui.render().unwrap();
    assert!(ui.click("build-firmware").unwrap());
    settle(&mut ui);
    ui.read(|desk| {
        let s = desk.setup.as_ref().unwrap();
        assert!(
            s.build.is_some()
                && s.error
                    .as_deref()
                    .is_some_and(|e| e.contains("not-a-feature"))
        );
        assert_eq!(
            s.image.as_ref().unwrap().index.artifact().fingerprint(),
            hash
        );
    });
    assert!(ui.element("board-review").unwrap().is_none());
    crate::tests::frame(&mut ui, "build-failure", size);
    assert!(ui.element("copy-build-error").unwrap().is_some());
    assert!(ui.click("close-build").unwrap());
    ui.render().unwrap();
    assert!(ui.click("reload-elf").unwrap());
    settle(&mut ui);
    ui.read(|desk| {
        assert_eq!(
            desk.setup
                .as_ref()
                .unwrap()
                .image
                .as_ref()
                .unwrap()
                .index
                .artifact()
                .fingerprint(),
            hash
        )
    });

    #[cfg(unix)]
    {
        let dir = tempfile::tempdir().unwrap();
        let source = ui.read(|desk| {
            desk.setup
                .as_ref()
                .unwrap()
                .image
                .as_ref()
                .unwrap()
                .path
                .clone()
        });
        std::fs::copy(source, dir.path().join("app.elf")).unwrap();
        std::fs::write(
            dir.path().join("verlet-build.toml"),
            r#"
[presets.bench]
command=["cp","app.elf","{board}.elf"]
elf="{board}.elf"
vars.board={default="chassis",choices=["chassis","gimbal"]}
vars.trace={default=true}
vars.mode={default="bench"}
"#,
        )
        .unwrap();
        assert!(ui.click("open-build").unwrap());
        ui.runtime()
            .update(|cx| root.update(cx, |desk, cx| desk.discover_project(dir.path().into(), cx)));
        settle(&mut ui);
        crate::tests::frame(&mut ui, "custom-build", size);
        assert!(ui.click("build-firmware").unwrap());
        settle(&mut ui);
        ui.read(|desk| {
            let s = desk.setup.as_ref().unwrap();
            assert!(s.build.is_none(), "{:?}", s.error);
            assert!(s.image.as_ref().unwrap().path.ends_with("chassis.elf"));
        });
    }
}

#[test]
fn a_service_session_runs_every_tool_through_the_daemon() {
    use verlet_client::{Access, Attach, wait};
    let profile = include_str!("../../../../../docs/examples/mock/h723.toml");
    crate::tests::service::with_service(|other, owner| {
        let target = Attach::MockProfile(profile.into());
        let id = owner.attach(target, Access::User, false).unwrap().id;
        let open = |client, owner| wait(crate::session::Remote::open(client, id, owner)).unwrap();
        let mut s = Setup {
            page: ConnectionPage::Tools,
            chip: "STM32H723VG".into(),
            ..Setup::default()
        };
        s.tools.address = "0x24000FC8".into();
        s.tools.register = "USART1.CR1".into();
        s.tools.live = Some(open(owner, true));
        for (tool, expected) in [
            (Tool::Backtrace, "divide"),
            (Tool::Faults, "DIVBYZERO"),
            (Tool::Memory, "24000FC8"),
            (Tool::Register, "0x0000000D"),
            (Tool::ResetHalt, "Halted"),
            (Tool::Inspect, "Already halted"),
            (Tool::Run, "Running"),
            (Tool::Flash, "Flashed and verified"),
            (Tool::Verify, "Verified"),
        ] {
            s.tools.tool = tool;
            let plan = prepare(&s).unwrap();
            assert_eq!(plan.flash.is_some(), tool == Tool::Flash);
            let lines = Arc::new(Mutex::new(Vec::new()));
            let seen = lines.clone();
            let update = Box::new(move |line| seen.lock().unwrap().push(line));
            let Outcome { result, ended } = wait((plan.execute)(update));
            let text = result.unwrap();
            assert!(!ended && text.contains(expected), "{tool:?}: {text}");
            if tool == Tool::Flash {
                let lines = lines.lock().unwrap();
                for phase in ["Erasing", "Programming", "Verifying"] {
                    assert!(lines.iter().any(|l| l.starts_with(phase)), "{lines:?}");
                }
            }
        }
        // Another client can review the change, but only the owner may make it.
        let _owner = s.tools.live.replace(open(other, false));
        s.tools.tool = Tool::Flash;
        let plan = prepare(&s).unwrap();
        let Outcome { result, ended } = wait((plan.execute)(Box::new(|_| {})));
        let error = result.unwrap_err();
        assert!(!ended && error.contains("token"), "{ended} {error}");
    });
}
