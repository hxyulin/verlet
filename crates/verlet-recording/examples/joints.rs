//! Record one six-second motion cycle, including a telemetry dropout.

use std::{env, error::Error, num::NonZeroU64};
use verlet_core::{
    Binding, BindingId, Capability, ClockSource, Descriptor, Field, MockHandlers, MockTarget,
    Operation, Role, Runtime, ScalarType, Signature, SourceError, Value, WatchOptions,
};
use verlet_recording::{Capture, Request};

fn frame(us: u64) -> Result<Value, SourceError> {
    // Lose the start of the return stroke. No field can reveal its exact time.
    if (3_800_000..4_200_000).contains(&us) {
        return Err(SourceError::Gap("telemetry dropout".into()));
    }
    let (mode, extension) = match us {
        ..1_000_000 => (0, 0.0),
        1_000_000..3_000_000 => (1, (us - 1_000_000) as f32 / 2_000_000.0),
        3_000_000..4_000_000 => (2, 1.0),
        4_000_000..6_000_000 => (3, (6_000_000 - us) as f32 / 2_000_000.0),
        _ => (0, 0.0),
    };
    Ok(Value::Record(
        [
            ("mode".into(), Value::U8(mode)),
            ("yaw".into(), Value::F32(90.0 * extension)),
            ("pitch".into(), Value::F32(-45.0 * extension)),
        ]
        .into(),
    ))
}

fn main() -> Result<(), Box<dyn Error>> {
    let path = env::args_os().nth(1).ok_or("expected a new MCAP path")?;
    let angle = Descriptor::scalar(ScalarType::F32).with_unit("deg".parse()?);
    let pose = Descriptor::record(
        "Pose",
        vec![
            Field::new("mode", Descriptor::scalar(ScalarType::U8)),
            Field::new("yaw", angle.clone()),
            Field::new("pitch", angle),
        ],
    );
    let mut target = MockTarget::new("bench".parse()?);
    let telemetry: BindingId = "telemetry".parse()?;
    let request = Request {
        id: "rig.pose".parse()?,
        selection: vec![],
        options: WatchOptions::new(50),
        origin_json: None,
    };
    target.add_capability(
        Capability::new(
            request.id.clone(),
            vec![Role::Signal],
            vec![Signature::Subscribe(pose)],
        ),
        &[Operation::Subscribe],
        MockHandlers::default()
            .sample(frame)
            .subscriptions([Binding::stream(telemetry.clone(), 50, ClockSource::Target)])
            .scheduled_stream(telemetry),
    )?;
    let runtime = Runtime::new();
    let session = runtime.client().open(runtime.attach_mock(target)?)?;
    let capture = Capture::subscribe(&session, [request])?;
    // Include both endpoints at 50 Hz.
    let stats = capture.write(path, NonZeroU64::new(301), || false)?;
    println!("{} samples, {} missing", stats.samples, stats.missing);
    Ok(())
}
