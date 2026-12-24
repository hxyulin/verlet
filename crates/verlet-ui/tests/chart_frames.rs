//! Frame costs of the replay board, for comparing RXUI versions.
//!
//! Four charts show eight 1 kHz traces, 5,000 samples each, in a 1440 x 1000
//! window. Needs a graphics adapter and system fonts:
//!
//! ```sh
//! cargo test --release -p verlet-ui --test chart_frames -- --ignored --nocapture
//! ```
//!
//! `update` changes the state or dispatches the input, `view` builds Verlet's
//! elements, `layout` is the rest of RXUI's prepare pass, `paint` prepares plot
//! geometry, encodes and submits, and `gpu` waits for the submission.
use rxui::{
    Bounds, IntoElement, PointerEvent, TestUi, View, ViewContext,
    drawing::{Framebuffer, FramebufferOptions, GraphicsContext, wgpu},
};
use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering::Relaxed},
    },
    time::{Duration, Instant},
};
use verlet_core::{
    Capability, Descriptor, Field, MockHandlers, MockTarget, Operation, ScalarType, Signature,
    Value, WatchOptions,
};
use verlet_recording::{Capture, Recording, Request};
use verlet_ui::{
    board::{Board, Host},
    layout::Edit,
    tracks::Tracks,
};

const SIZE: [u32; 2] = [1440, 1000];
const WARMUP: usize = 60;
const FRAMES: usize = 300;
/// Ten seconds at 1 kHz.
const SAMPLES: u64 = 10_000;
/// Neighbors share a unit, so each pair shares a chart.
const SIGNALS: [(&str, &str); 8] = [
    ("speed", "rad/s"),
    ("speed_target", "rad/s"),
    ("current", "A"),
    ("current_target", "A"),
    ("angle", "rad"),
    ("angle_target", "rad"),
    ("bus", "V"),
    ("bus_filtered", "V"),
];
const COUNTERS: [&str; 10] = [
    "allocs",
    "alloc KiB",
    "views",
    "new nodes",
    "styles",
    "measures",
    "layouts",
    "glyph KiB",
    "text draws",
    "new pages",
];

/// Counts heap requests on every thread.
struct Counting;
static ALLOCS: AtomicU64 = AtomicU64::new(0);
static BYTES: AtomicU64 = AtomicU64::new(0);

fn count(bytes: usize) {
    ALLOCS.fetch_add(1, Relaxed);
    BYTES.fetch_add(bytes as u64, Relaxed);
}

// SAFETY: every call goes to `System` with the caller's arguments unchanged.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count(layout.size());
        // SAFETY: the caller upholds the contract of `alloc`.
        unsafe { System.alloc(layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        count(layout.size());
        // SAFETY: the caller upholds the contract of `alloc_zeroed`.
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        count(size);
        // SAFETY: the caller upholds the contract of `realloc`.
        unsafe { System.realloc(ptr, layout, size) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: the caller upholds the contract of `dealloc`.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static HEAP: Counting = Counting;

struct Stage {
    board: Board,
    /// Time spent in `Board::view` since the last reset.
    built: Rc<Cell<Duration>>,
}

impl Host for Stage {
    fn board(&mut self) -> Option<&mut Board> {
        Some(&mut self.board)
    }
    fn toggle_play(&mut self) {}
    fn pause(&mut self) {}
}

impl View for Stage {
    fn view(&self, cx: &mut ViewContext<'_, Self>) -> impl IntoElement {
        let start = Instant::now();
        let element = self.board.view(cx);
        self.built.set(self.built.get() + start.elapsed());
        element
    }
}

/// The mock advances one sample per writer pass, so the file has no gaps and
/// its values and source times are the same in every run.
fn recording() -> Rc<Tracks> {
    let fields = SIGNALS.map(|(name, unit)| {
        let scalar = Descriptor::scalar(ScalarType::F32);
        Field::new(name, scalar.with_unit(unit.parse().unwrap()))
    });
    let reading = Descriptor::record("Reading", fields.into());
    let mut target = MockTarget::new("bench".parse().unwrap());
    target
        .add_capability(
            Capability::new(
                "motor".parse().unwrap(),
                vec![],
                vec![Signature::Subscribe(reading)],
            ),
            &[Operation::Subscribe],
            MockHandlers::default().sample(|us| {
                let t = us as f64 / 1e6;
                let fields = SIGNALS.iter().enumerate().map(|(i, (name, _))| {
                    let wave = (t * (4. + i as f64)).sin() * 20.;
                    let ripple = (t * 1_900. + i as f64).sin() * 2.;
                    ((*name).to_owned(), Value::F32((wave + ripple) as f32))
                });
                Ok(Value::Record(fields.collect()))
            }),
        )
        .unwrap();
    let request = Request {
        id: "motor".parse().unwrap(),
        selection: vec![],
        options: WatchOptions::new(1_000),
        origin_json: None,
    };
    let capture = Capture::subscribe(&target.open().unwrap(), [request]).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("bench.mcap");
    let stats = capture
        .write_with_progress(&path, std::num::NonZeroU64::new(SAMPLES), |_| {
            target.sample_due();
            target.advance_us(1_000).unwrap();
            false
        })
        .unwrap();
    assert_eq!((stats.samples, stats.missing), (SAMPLES, 0));
    Rc::new(Tracks::new(Arc::new(Recording::open(&path).unwrap())).unwrap())
}

struct Bench {
    graphics: GraphicsContext,
    target: Framebuffer,
    ui: TestUi<Stage>,
    built: Rc<Cell<Duration>>,
    ticks: u32,
}

impl Bench {
    /// A new window with its own painter and caches.
    fn new(graphics: &GraphicsContext, tracks: &Rc<Tracks>) -> Self {
        let mut board = Board::open(tracks.clone());
        for track in 2..SIGNALS.len() {
            let chart = board.charts().get(track / 2).map(|c| c.id);
            board.edit(Edit::Place(board.source(track), chart)).unwrap();
        }
        assert_eq!(board.charts().len(), 4);
        board.seek(tracks.recording.seek(0)[SAMPLES as usize / 2].elapsed_us);
        let built = Rc::default();
        let stage = Stage {
            board,
            built: Rc::clone(&built),
        };
        let mut ui = TestUi::new(graphics, SIZE, stage).unwrap();
        ui.painter_mut().fonts_mut().load_system_fonts();
        let target = graphics
            .create_framebuffer(FramebufferOptions::new(SIZE[0], SIZE[1]))
            .unwrap();
        let mut bench = Self {
            graphics: graphics.clone(),
            target,
            ui,
            built,
            ticks: 0,
        };
        // The scroll viewport reaches the board one frame late.
        for _ in 0..3 {
            bench.frame(|_| {});
        }
        // The recorder's wall clock picks the first span. Zoom to the 10 s
        // limit, then to half of it.
        let center = at(bench.plot(), 0.5);
        for delta in [2_000., 0.5_f32.ln() / 0.005] {
            bench.frame(|ui| {
                ui.wheel(center, [0., delta]).unwrap();
            });
        }
        let span = bench.ui.read(|s| s.board.span());
        assert!((4_990_000..5_010_000).contains(&span), "{span}");
        for chart in 1..=4 {
            let b = bench.ui.element(format!("chart-{chart}")).unwrap().unwrap();
            assert!(b.bounds.y + b.bounds.height <= SIZE[1] as f32, "{chart}");
        }
        bench
    }

    fn plot(&mut self) -> Bounds {
        self.ui.element("chart-1").unwrap().unwrap().bounds
    }

    /// One frame as a window draws it, without reading pixels back.
    fn frame(&mut self, step: impl FnOnce(&mut TestUi<Stage>)) -> [Duration; 5] {
        self.ticks += 1;
        let start = Instant::now();
        let time = Duration::from_millis(16) * self.ticks;
        let _ = self.ui.runtime().begin_frame(time);
        step(&mut self.ui);
        self.ui.runtime().flush().unwrap();
        let updated = Instant::now();
        self.built.take();
        self.ui.prepare().unwrap();
        let prepared = Instant::now();
        let (_, ui, painter) = self.ui.parts();
        painter
            .prepare(&*ui, &self.target.render_format(), 1.)
            .unwrap();
        let mut frame = self.target.begin_frame().unwrap();
        painter
            .compose(&*ui, &mut frame, 1., |frame, composed| {
                let pass = frame.render_pass().clear_color(wgpu::Color::BLACK);
                composed.paint(&mut pass.begin()?)
            })
            .unwrap();
        let _ = frame.finish().unwrap();
        let painted = Instant::now();
        let wait = wgpu::PollType::wait_indefinitely();
        let _ = self.graphics.device().poll(wait).unwrap();
        let view = self.built.take();
        [
            updated - start,
            view,
            (prepared - updated).saturating_sub(view),
            painted - prepared,
            painted.elapsed(),
        ]
    }

    /// Totals in the order of [`COUNTERS`].
    fn counters(&mut self) -> [u64; COUNTERS.len()] {
        let ui = self.ui.ui().stats();
        let text = self.ui.painter_mut().painter().text().stats();
        [
            ALLOCS.load(Relaxed),
            BYTES.load(Relaxed),
            ui.component_evaluations,
            ui.created_nodes,
            ui.style_resolutions,
            ui.measurements,
            ui.layout_passes,
            text.geometry_bytes,
            text.draw_calls,
            self.graphics.upload_stats().pages_created,
        ]
    }

    fn run(mut self, name: &str, step: impl Fn(&mut TestUi<Stage>, Bounds, usize)) {
        let plot = self.plot();
        for i in 0..WARMUP {
            self.frame(|ui| step(ui, plot, i));
        }
        let mut frames = Vec::with_capacity(FRAMES);
        let before = self.counters();
        for i in WARMUP..WARMUP + FRAMES {
            frames.push(self.frame(|ui| step(ui, plot, i)));
        }
        let after = self.counters();
        let ms = |part: &dyn Fn(&[Duration; 5]) -> Duration, percent: usize| {
            let mut times: Vec<_> = frames.iter().map(part).collect();
            times.sort_unstable();
            times[(FRAMES - 1) * percent / 100].as_secs_f64() * 1e3
        };
        let cpu = |f: &[Duration; 5]| f[..4].iter().sum::<Duration>();
        print!("{name:<8}{:>9.3}{:>9.3} |", ms(&cpu, 50), ms(&cpu, 95));
        for phase in 0..5 {
            print!("{:>9.3}", ms(&|f: &[Duration; 5]| f[phase], 50));
        }
        println!();
        print!("{:<8}", "");
        for (i, label) in COUNTERS.iter().enumerate() {
            let mut each = (after[i] - before[i]) as f64 / FRAMES as f64;
            if label.ends_with("KiB") {
                each /= 1024.;
            }
            print!(
                " {label} {each:.1}{}",
                if i + 1 == COUNTERS.len() { "\n" } else { "," }
            );
        }
        // A workload that changes the board has to rebuild it in each frame.
        let views = after[2] - before[2];
        assert!(name == "idle" || views >= FRAMES as u64, "{name}: {views}");
    }
}

fn at(b: Bounds, x: f32) -> [f32; 2] {
    [b.x + b.width * x, b.y + b.height * 0.5]
}

fn update(ui: &mut TestUi<Stage>, change: impl FnOnce(&mut Stage)) {
    let root = ui.entity().clone();
    ui.runtime()
        .update(|cx| root.update(cx, |stage, _| change(stage)));
}

#[test]
#[ignore = "benchmark: needs --release, a graphics adapter and system fonts"]
fn chart_frames() {
    if cfg!(debug_assertions) {
        println!("Debug build. Use --release for numbers worth comparing.");
    }
    let tracks = recording();
    let elapsed: Vec<_> = tracks
        .recording
        .seek(0)
        .iter()
        .map(|e| e.elapsed_us)
        .collect();
    let graphics = pollster::block_on(GraphicsContext::headless()).unwrap();
    println!("{}, {FRAMES} frames", graphics.adapter().get_info().name);
    println!("Medians in ms except p95. Counters are means per frame.");
    print!("{:<8}{:>9}{:>9} |", "", "cpu", "cpu p95");
    for phase in ["update", "view", "layout", "paint", "gpu"] {
        print!("{phase:>9}");
    }
    println!();
    let bench = || Bench::new(&graphics, &tracks);

    // Repaint without a change, then rebuild an unchanged board.
    bench().run("idle", |_, _, _| {});
    bench().run("rebuild", |ui, _, _| update(ui, |_| {}));
    // The playhead moves 12 ms per frame, and every trace with it.
    bench().run("replay", |ui, _, i| {
        update(ui, |s| s.board.seek(elapsed[2_600 + 12 * i]));
    });
    // The crosshair and its readout move over traces that stay.
    bench().run("hover", |ui, plot, i| {
        let x = 0.1 + 0.8 * (i % 100) as f32 / 100.;
        ui.pointer(PointerEvent::Moved(at(plot, x))).unwrap();
    });
    // Twenty wheel steps in, then twenty out, between 5 s and 2.2 s.
    bench().run("zoom", |ui, plot, i| {
        let delta = if i / 20 % 2 == 0 { -8. } else { 8. };
        ui.wheel(at(plot, 0.5), [0., delta]).unwrap();
    });
}
