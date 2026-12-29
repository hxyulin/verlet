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
    let mut bench = Bench::new(desk);
    bench.frame();
    println!(
        "GPU initialization through first readback: {:?}",
        start.elapsed()
    );

    let mut prepare = Vec::new();
    let mut total = Vec::new();
    let cadence = Duration::from_secs_f64(1. / 60.);
    for i in 0..330 {
        let start = Instant::now();
        bench.refresh(Desk::refresh);
        bench.prepare();
        let prepared = start.elapsed();
        bench.paint();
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

#[path = "../../../../tools/rxui_alloc.rs"]
pub(super) mod heap;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

fn catalog(reads: &Arc<AtomicUsize>, expand: bool) -> Desk {
    let runtime = Arc::new(Runtime::new());
    let session = browse::open(&runtime, browse::target(reads, browse::declared()));
    let mut desk = Desk::new(runtime, Pump::new(|| true).unwrap(), None).unwrap();
    let mut tab = Tab::from_workspace(Workspace::empty(session).unwrap());
    if expand {
        browse::fold(&mut tab, "samples", true);
    }
    desk.tabs.push(tab);
    desk
}

// Feed the usual reader buffers on a synthetic clock. Publish through the same
// refresh path as the live desktop, without waiting for a background reader.
fn advance(desk: &mut Desk, tick: u64) {
    let end = 500 + tick * 100 / 60;
    for (trace, row) in desk.active().work.rows.iter().enumerate() {
        let mut history = row.buffer().unwrap().lock().unwrap();
        for sequence in history.total..=end {
            history.push(WatchEvent::Sample(verlet_core::Sample {
                sequence,
                time_us: sequence * 10_000,
                value: Value::F32((0.04 * sequence as f32 + trace as f32).sin() * 20.),
            }));
            if history.events.len() > 501 {
                history.before_us = history.events.pop_front().map(|e| e.time_us());
            }
        }
        assert_eq!(history.events.len(), 501);
    }
    desk.refresh();
}

fn report(mut frames: Vec<Duration>, allocs: u64) {
    frames.sort_unstable();
    let ms = |p: usize| frames[(frames.len() - 1) * p / 100].as_secs_f64() * 1000.;
    println!(
        "METRIC {:.6} {:.6} {:.2}",
        ms(50),
        ms(95),
        allocs as f64 / frames.len() as f64
    );
}

#[test]
#[ignore = "release benchmark with system fonts and GPU readback"]
fn desktop_frames() {
    let case = std::env::var("VERLET_WORKLOAD").unwrap_or_else(|_| "live".into());
    let case = case.as_str();
    let reads = Arc::new(AtomicUsize::new(0));
    let before = heap::ALLOCS.load(Relaxed);
    let start = Instant::now();
    let desk = match case {
        "search" | "scroll" => catalog(&reads, case == "scroll"),
        "live" | "paused" | "leak" | "startup" => {
            let mut desk = demo_desk();
            assert_eq!(desk.active().work.rows.len(), 2);
            for row in &mut desk.active().work.rows {
                row.simulated_reader();
            }
            advance(&mut desk, 0);
            if case == "paused" {
                desk.active().work.freeze();
            }
            desk
        }
        _ => panic!("unknown workload {case}"),
    };
    let mut bench = Bench::new(desk);
    bench.frame();
    if case == "startup" {
        let elapsed = start.elapsed();
        let count = heap::ALLOCS.load(Relaxed) - before;
        assert!(bench.ui.has(Find::key("freeze")));
        report(vec![elapsed], count);
        return;
    }

    let mut point = [0., 0.];
    if case == "search" {
        let point = bench.ui.find(Find::key("search")).center();
        let window = bench.ui.window();
        window.pointer_moved(point);
        window.pointer_pressed(rxui::PointerButton::Primary);
        window.pointer_released(rxui::PointerButton::Primary);
        bench.frame();
    } else if case == "scroll" {
        let [x, y, width, _] = bench.ui.find(Find::key("search")).rect;
        point = [x + width * 0.5, y + 120.];
    }

    const WARM: usize = 30;
    let count = if case == "leak" { 18_000 } else { 300 };
    let mut frames = Vec::with_capacity(count);
    let mut allocations = 0;
    for i in 0..WARM + count {
        let before = heap::ALLOCS.load(Relaxed);
        let start = Instant::now();
        bench
            .ui
            .window()
            .set_time(Duration::from_secs_f64((i + 1) as f64 / 60.));
        match case {
            "live" | "leak" => bench.refresh(|d| advance(d, i as u64 + 1)),
            "scroll" => {
                let dy = if i % 40 < 20 { 48. } else { -48. };
                bench.ui.window().pointer_moved(point);
                bench.ui.window().wheel([0., dy]);
            }
            "search" => {
                let j = i % 10;
                if j < 5 {
                    assert!(bench.ui.window().text_committed(&"speed"[j..j + 1]));
                } else {
                    assert!(bench.ui.window().key_pressed(Key::Backspace));
                }
            }
            _ => {}
        }
        bench.frame();
        let elapsed = start.elapsed();
        if i >= WARM {
            allocations += heap::ALLOCS.load(Relaxed) - before;
            frames.push(elapsed);
        }
        if i == 19 && case == "scroll" {
            assert!(bench.desk.read(|d| d.tabs[0].scroll.offset()[1] > 0.));
        }
        if i == 4 && case == "search" {
            assert!(bench.desk.read(|d| d.tabs[0].search == "speed"));
        }
        if case == "leak" && i + 1 >= WARM && (i + 1 - WARM).is_multiple_of(3600) {
            println!("MEMORY {} {}", std::process::id(), (i + 1 - WARM) / 60);
            // The runner samples this process while it is still alive.
            if std::env::var_os("VERLET_SAMPLE_MEMORY").is_some() {
                std::io::stdin().read_line(&mut String::new()).unwrap();
            }
        }
    }
    assert_eq!(reads.load(Relaxed), 0);
    report(frames, allocations);
}

use rxui::{
    Entity, Ui, View,
    render::{
        cpu::{Cpu, CpuTarget, Format},
        engine::Engine,
        scene::{Backend, Counts},
        text::TextEngine,
        webgpu::WebGpu,
        wgpu,
    },
};
const SIZE: [u32; 2] = [1280, 820];

// Mount after TestUi's first, empty frame so the system font engine owns
// all glyphs, including those of the first measured picture.
struct Stage(Option<Entity<Desk>>);
impl View for Stage {
    fn build(&self, ui: &mut Ui<'_, Self>) {
        ui.part(|stage, ui| {
            if let Some(desk) = &stage.0 {
                ui.view(desk).fill();
            }
        });
    }
}
struct Bench {
    ui: TestUi<Stage>,
    desk: Entity<Desk>,
    engine: Engine,
    renderer: Renderer,
}
impl Bench {
    fn new(desk: Desk) -> Self {
        let renderer = match std::env::var("VERLET_RENDERER").as_deref().unwrap_or("cpu") {
            "gpu" => Renderer::new(true),
            "cpu" => Renderer::new(false),
            other => panic!("unknown renderer {other}"),
        };
        let desk = Entity::new(desk);
        let mut ui = TestUi::new(Stage(None), SIZE.map(|n| n as f32));
        ui.view().update(|stage, cx| {
            stage.0 = Some(desk.clone());
            cx.notify();
        });
        ui.window().set_theme(crate::view::themes().dark().clone());
        ui.window().invalidate_scene();
        let mut engine = Engine::new();
        engine.load_system_fonts();
        Self {
            ui,
            desk,
            engine,
            renderer,
        }
    }
    fn refresh(&self, step: impl FnOnce(&mut Desk)) {
        self.desk.update(|d, _| {
            step(d);
            d.readings.update(|n| *n += 1);
        });
    }
    fn prepare(&mut self) {
        self.ui.window().frame(&mut self.engine);
    }
    fn paint(&mut self) {
        std::hint::black_box(self.renderer.paint(&mut self.ui, &mut self.engine));
    }
    fn frame(&mut self) {
        self.prepare();
        self.paint();
    }
}
enum Renderer {
    Cpu(Box<Cpu>, <Cpu as Backend>::Scene, Vec<u8>),
    Gpu(Box<WebGpu>, <WebGpu as Backend>::Scene, Box<Readback>),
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
            label: Some("desktop frames"),
            size: wgpu::Extent3d {
                width: SIZE[0],
                height: SIZE[1],
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Bgra8UnormSrgb,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        Self::Gpu(
            Box::new(WebGpu::new(&device, &queue)),
            Default::default(),
            Box::new(Readback::new(device, queue, texture)),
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
                let counts = gpu.draw(scene, &ui.window().scene(), &target.view).unwrap();
                target.copy(gpu);
                counts
            }
        }
    }
}
struct Readback {
    device: wgpu::Device,
    queue: wgpu::Queue,
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    buffer: wgpu::Buffer,
}
impl Readback {
    fn new(device: wgpu::Device, queue: wgpu::Queue, texture: wgpu::Texture) -> Self {
        let buffer = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("desktop readback"),
            size: u64::from(SIZE[0] * SIZE[1] * 4),
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let view = texture.create_view(&Default::default());
        Self {
            device,
            queue,
            texture,
            view,
            buffer,
        }
    }
    fn copy(&self, gpu: &mut WebGpu) {
        let mut encoder = self.device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            self.texture.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &self.buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(SIZE[0] * 4),
                    rows_per_image: Some(SIZE[1]),
                },
            },
            self.texture.size(),
        );
        self.queue.submit([encoder.finish()]);
        let slice = self.buffer.slice(..);
        slice.map_async(wgpu::MapMode::Read, |result| result.unwrap());
        gpu.wait();
        {
            let pixels = slice.get_mapped_range().unwrap();
            std::hint::black_box(&pixels[..]);
        }
        self.buffer.unmap();
    }
}
