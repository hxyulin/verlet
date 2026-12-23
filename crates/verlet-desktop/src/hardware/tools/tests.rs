use super::inspect::hex_dump;
use super::*;
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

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
            plan.execute = Box::new(|progress| {
                progress("Working".into());
                Ok("Verified".into())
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
        let plan = s.board_request().unwrap().prepare().unwrap();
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
    let plan = s.board_request().unwrap().prepare().unwrap();
    assert!(plan.summary.contains("0x40011000"));
    assert!(plan.effect.contains("FIFO"));
    for name in [
        "USART1",
        "USART1.not_a_register",
        "GPIOA.AFR[2]",
        "GPIOA.BSRR",
    ] {
        s.tools.register = name.into();
        assert!(s.board_request().unwrap().prepare().is_err(), "{name}");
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
    assert!(ui.click("demos").unwrap());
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
