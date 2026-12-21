//! Mock joint signals for the example arm. The core demo target knows nothing
//! about them.
use super::Role;
use verlet_core::{
    Binding, BindingId, Capability, ClockSource, Descriptor, Error, Field, MockHandlers,
    MockTarget, Operation, Role as Hint, ScalarType, Signature, Value,
};

pub const ROUTE: &str = "telemetry";
/// The measured pose follows the command by this delay.
const LAG_US: u64 = 150_000;

pub struct Preset {
    pub path: &'static str,
    pub joint: usize,
    pub role: Role,
    pub reversed: bool,
    pub offset: &'static str,
}

const fn preset(path: &'static str, joint: usize, role: Role) -> Preset {
    Preset {
        path,
        joint,
        role,
        reversed: false,
        offset: "",
    }
}

/// The shoulder encoder reads 35° high. The elbow motor turns backwards and
/// reads zero when the joint is at 90°.
pub const PRESETS: [Preset; 6] = [
    preset("arm.state.yaw", 0, Role::Measured),
    Preset {
        offset: "-35",
        ..preset("arm.state.shoulder", 1, Role::Measured)
    },
    Preset {
        reversed: true,
        offset: "90",
        ..preset("arm.state.elbow", 2, Role::Measured)
    },
    preset("arm.command.yaw", 0, Role::Commanded),
    preset("arm.command.shoulder", 1, Role::Commanded),
    preset("arm.command.elbow", 2, Role::Commanded),
];

/// Commanded joint angles in degrees.
pub fn command(time_us: u64) -> [f64; 3] {
    let wave = |period: f64| (std::f64::consts::TAU * time_us as f64 / 1e6 / period).sin();
    [40. * wave(8.), 50. + 20. * wave(6.), -70. + 30. * wave(5.)]
}

/// Raw encoder readings before calibration, in the units each signal declares.
fn encoders(time_us: u64) -> [f64; 3] {
    let [yaw, shoulder, elbow] = command(time_us.saturating_sub(LAG_US));
    [yaw.to_radians(), shoulder + 35., (90. - elbow).to_radians()]
}

pub fn add(target: &mut MockTarget) -> Result<(), Error> {
    type Source = fn(u64) -> [f64; 3];
    let signals: [(&str, &str, [&str; 3], Source); 2] = [
        ("arm.state", "ArmState", ["rad", "deg", "rad"], encoders),
        ("arm.command", "ArmCommand", ["deg"; 3], command),
    ];
    let names = ["yaw", "shoulder", "elbow"];
    for (id, record, units, source) in signals {
        let mut fields = Vec::new();
        for (name, unit) in names.into_iter().zip(units) {
            let float = Descriptor::scalar(ScalarType::F32);
            fields.push(Field::new(name, float.with_unit(unit.parse()?)));
        }
        let state = Descriptor::record(record, fields);
        let route: BindingId = ROUTE.parse()?;
        target.add_capability(
            Capability::new(
                id.parse()?,
                vec![Hint::Signal],
                vec![Signature::Read(state.clone()), Signature::Subscribe(state)],
            ),
            &[Operation::Read, Operation::Subscribe],
            MockHandlers::default()
                .sample(move |us| {
                    let values = names.into_iter().zip(source(us));
                    Ok(Value::Record(
                        values
                            .map(|(name, v)| (name.into(), Value::F32(v as f32)))
                            .collect(),
                    ))
                })
                .subscriptions([
                    Binding::poll("mock".parse()?, 100, ClockSource::Host),
                    Binding::stream(route.clone(), 1000, ClockSource::Target),
                ])
                .scheduled_stream(route),
        )?;
    }
    Ok(())
}
