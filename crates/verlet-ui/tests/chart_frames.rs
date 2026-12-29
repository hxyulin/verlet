//! Frame costs of the replay board, for comparing RXUI versions.
//!
//! Four charts show eight 1 kHz traces, 5,000 samples each, in a 1440 x 1000
//! window. Use VERLET_RENDERER=gpu for wgpu, or cpu (default).
//! VERLET_WORKLOAD selects one case. Both use system fonts.
//!
//! ```sh
//! cargo test --release -p verlet-ui --test chart_frames -- --ignored --nocapture
//! ```
//!
//! `update` changes the state or dispatches the input, `view` builds Verlet's
//! board, `layout` includes the remaining parts and canvas geometry, `paint`
//! renders the scene, and `gpu` waits for the submission.
use rxui::{
    Entity, Find, TestUi, Ui, View,
    render::{
        cpu::{Cpu, CpuTarget, Format},
        engine::Engine,
        scene::{Backend, Counts},
        text::TextEngine,
        webgpu::WebGpu,
        wgpu,
    },
};
type Bounds = [f32; 4];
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
    "parts",
    "bindings",
    "canvases",
    "layouts",
    "texts",
    "instances",
    "draws",
    "upload KiB",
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
    mounted: bool,
    board: Board,
    /// Time spent in `Board::view` since the last reset.
    built: Rc<Cell<Duration>>,
}

impl Host for Stage {
    fn board_ref(&self) -> Option<&Board> {
        Some(&self.board)
    }
    fn board(&mut self) -> Option<&mut Board> {
        Some(&mut self.board)
    }
    fn toggle_play(&mut self) {}
    fn pause(&mut self) {}
}

impl View for Stage {
    fn build(&self, ui: &mut Ui<'_, Self>) {
        ui.part(|stage, ui| {
            if stage.mounted {
                let start = Instant::now();
                stage.board.view(ui);
                stage.built.set(stage.built.get() + start.elapsed());
            }
        });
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

enum Renderer {
    Cpu(Box<Cpu>, <Cpu as Backend>::Scene, Vec<u8>),
    Gpu(Box<WebGpu>, <WebGpu as Backend>::Scene, wgpu::TextureView),
}
impl Renderer {
    fn new(gpu: bool) -> Self {
        if !gpu {
            return Self::Cpu(
                Box::new(Cpu::new()),
                Default::default(),
                vec![0; (SIZE[0] * SIZE[1] * 4) as usize],
            );
        }
        let instance = wgpu::Instance::default();
        let adapter = pollster::block_on(instance.request_adapter(&Default::default())).unwrap();
        let (device, queue) =
            pollster::block_on(adapter.request_device(&Default::default())).unwrap();
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("chart frames"),
            size: wgpu::Extent3d {
                width: SIZE[0],
                height: SIZE[1],
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Bgra8UnormSrgb,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        Self::Gpu(
            Box::new(WebGpu::new(&device, &queue)),
            Default::default(),
            texture.create_view(&Default::default()),
        )
    }
    fn paint(&mut self, ui: &mut TestUi<Stage>, engine: &mut Engine) -> Counts {
        let glyphs = engine.take_uploads();
        let size = engine.texture_size();
        match self {
            Self::Cpu(cpu, scene, pixels) => {
                cpu.set_glyphs(size, &glyphs).unwrap();
                cpu.draw(
                    scene,
                    &ui.window().scene(),
                    CpuTarget {
                        pixels,
                        stride: SIZE[0] as usize * 4,
                        format: Format::Rgba,
                        age: 1,
                        newest: None,
                        is_layer: false,
                    },
                )
                .unwrap()
            }
            Self::Gpu(gpu, scene, target) => {
                gpu.set_glyphs(size, &glyphs).unwrap();
                gpu.draw(scene, &ui.window().scene(), target).unwrap()
            }
        }
    }
}
struct Bench {
    renderer: Renderer,
    engine: Engine,
    counts: [u64; 10],
    ui: TestUi<Stage>,
    built: Rc<Cell<Duration>>,
    ticks: u32,
}

impl Bench {
    /// A new window with its own painter and caches.
    fn new(gpu: bool, tracks: &Rc<Tracks>) -> Self {
        let mut board = Board::open(tracks.clone());
        for track in 2..SIGNALS.len() {
            let chart = board.charts().get(track / 2).map(|c| c.id);
            board.edit(Edit::Place(board.source(track), chart)).unwrap();
        }
        assert_eq!(board.charts().len(), 4);
        board.seek(tracks.recording.seek(0)[SAMPLES as usize / 2].elapsed_us);
        let built = Rc::default();
        let stage = Stage {
            mounted: false,
            board,
            built: Rc::clone(&built),
        };

        // TestUi provides key lookup. Only the benchmark's Engine lays out the board
        // and supplies its glyphs to the backend, including the first frame.
        let entity = Entity::new(stage);
        let mut ui = TestUi::of(&entity, SIZE.map(|n| n as f32));
        entity.update(|stage, cx| {
            stage.mounted = true;
            cx.notify();
        });
        ui.window().invalidate_scene();
        let mut engine = Engine::new();
        engine.load_system_fonts();
        let mut bench = Self {
            renderer: Renderer::new(gpu),
            engine,
            counts: [0; 10],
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
                ui.window().pointer_moved(center);
                assert!(ui.window().wheel([0., delta]));
            });
        }
        let span = bench.ui.read(|s| s.board.span());
        assert!((4_990_000..5_010_000).contains(&span), "{span}");
        for chart in 1..=4 {
            let b = bench.ui.find(Find::key(format!("chart-{chart}"))).rect;
            assert!(b[1] + b[3] <= SIZE[1] as f32, "{chart}");
        }
        bench
    }

    fn plot(&mut self) -> Bounds {
        self.ui.find(Find::key("chart-1")).rect
    }

    /// One frame as a window draws it, without reading pixels back.
    fn frame(&mut self, step: impl FnOnce(&mut TestUi<Stage>)) -> [Duration; 5] {
        self.ticks += 1;
        let start = Instant::now();
        let time = Duration::from_millis(16) * self.ticks;

        self.ui.window().set_time(time);
        self.built.take();
        step(&mut self.ui);
        let updated = Instant::now();
        let counts = self.ui.window().frame(&mut self.engine);
        let prepared = Instant::now();
        let draw = self.renderer.paint(&mut self.ui, &mut self.engine);
        let painted = Instant::now();
        if let Renderer::Gpu(gpu, ..) = &mut self.renderer {
            gpu.wait();
        }
        let wait = painted.elapsed();
        let view = self.built.take();
        for (total, n) in self.counts[2..].iter_mut().zip(
            [
                counts.parts,
                counts.bindings,
                counts.canvases,
                counts.laid_out,
                counts.texts,
                counts.instances,
                draw.draws,
            ]
            .map(u64::from)
            .into_iter()
            .chain([draw.bytes]),
        ) {
            *total += n;
        }
        [
            updated - start,
            view,
            (prepared - updated).saturating_sub(view),
            painted - prepared,
            wait,
        ]
    }
    fn counters(&self) -> [u64; 10] {
        let mut counts = self.counts;
        counts[0] = ALLOCS.load(Relaxed);
        counts[1] = BYTES.load(Relaxed);
        counts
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
        // Every active workload must update at least one part per frame on average.
        let views = after[2] - before[2];
        assert!(name == "idle" || views >= FRAMES as u64, "{name}: {views}");
    }
}

fn at(b: Bounds, x: f32) -> [f32; 2] {
    [b[0] + b[2] * x, b[1] + b[3] * 0.5]
}

fn update(ui: &mut TestUi<Stage>, change: impl FnOnce(&mut Stage)) {
    ui.view().update(|stage, cx| {
        change(stage);
        cx.notify();
    });
}
#[test]
#[ignore = "benchmark with system fonts, optional GPU"]
fn chart_frames() {
    let renderer = std::env::var("VERLET_RENDERER").unwrap_or_else(|_| "cpu".into());
    assert!(matches!(renderer.as_str(), "cpu" | "gpu"));
    let selected = std::env::var("VERLET_WORKLOAD").ok();
    assert!(matches!(
        selected.as_deref(),
        None | Some("idle" | "rebuild" | "replay" | "hover" | "zoom")
    ));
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
    println!("{renderer}, {FRAMES} frames");
    println!("Medians in ms except p95. Counters are means per frame.");
    print!("{:<8}{:>9}{:>9} |", "", "cpu", "cpu p95");
    for phase in ["update", "view", "layout", "paint", "gpu"] {
        print!("{phase:>9}");
    }
    println!();
    let bench = |name: &str, step: &dyn Fn(&mut TestUi<Stage>, Bounds, usize)| {
        if selected.as_deref().is_none_or(|s| s == name) {
            Bench::new(renderer == "gpu", &tracks).run(name, step);
        }
    };

    // Repaint without a change, then rebuild an unchanged board.
    bench("idle", &|_, _, _| {});
    bench("rebuild", &|ui, _, _| update(ui, |_| {}));
    // The playhead moves 12 ms per frame, and every trace with it.
    bench("replay", &|ui, _, i| {
        update(ui, |s| s.board.seek(elapsed[2_600 + 12 * i]));
    });
    // The crosshair and its readout move over traces that stay.
    bench("hover", &|ui, plot, i| {
        let x = 0.1 + 0.8 * (i % 100) as f32 / 100.;
        ui.window().pointer_moved(at(plot, x));
    });
    // Twenty wheel steps in, then twenty out, between 5 s and 2.2 s.
    bench("zoom", &|ui, plot, i| {
        let delta = if i / 20 % 2 == 0 { -8. } else { 8. };
        ui.window().pointer_moved(at(plot, 0.5));
        assert!(ui.window().wheel([0., delta]));
    });
}
