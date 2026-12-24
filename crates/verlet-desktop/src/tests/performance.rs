//! End-to-end timings for the live two-plot desk. Use a release build and
//! --ignored --nocapture. GPU readback is included, window presentation isn't.
use super::*;

#[test]
#[ignore = "requires a GPU adapter and system fonts, reports timings"]
fn live_desk_timings() {
    let mut desk = demo_desk();
    // Allow for timer coalescing when macOS throttles a background test.
    let deadline = Instant::now() + Duration::from_secs(15);
    while desk
        .active()
        .work
        .rows
        .iter()
        .any(|r| r.live.events.len() < 100)
    {
        assert!(Instant::now() < deadline, "demo reader timeout");
        std::thread::sleep(Duration::from_millis(10));
        desk.refresh();
    }

    let start = Instant::now();
    let graphics = pollster::block_on(GraphicsContext::headless()).unwrap();
    let mut ui = TestUi::new(&graphics, [1280, 820], desk).unwrap();
    ui.painter_mut().fonts_mut().load_system_fonts();
    ui.parts().1.set_theme(crate::view::themes().dark).unwrap();
    std::hint::black_box(ui.render().unwrap());
    println!(
        "GPU initialization through first readback: {:?}",
        start.elapsed()
    );

    let root = ui.entity().clone();
    let mut prepare = Vec::new();
    let mut total = Vec::new();
    let cadence = Duration::from_secs_f64(1. / 60.);
    for i in 0..330 {
        let start = Instant::now();
        ui.runtime()
            .update(|cx| root.update(cx, |desk, _| desk.refresh()));
        ui.prepare().unwrap();
        let prepared = start.elapsed();
        std::hint::black_box(ui.render().unwrap());
        let elapsed = start.elapsed();
        if i >= 30 {
            prepare.push(prepared);
            total.push(elapsed);
        }
        std::thread::sleep(cadence.saturating_sub(elapsed));
    }
    for (name, mut times) in [
        ("refresh and prepare", prepare),
        ("through readback", total),
    ] {
        times.sort_unstable();
        println!(
            "{name}: p50 {:?}, p95 {:?}",
            times[times.len() / 2],
            times[times.len() * 95 / 100]
        );
    }
}
