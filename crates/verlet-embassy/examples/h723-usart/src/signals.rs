//! The loop and USART signals, shared with the host tests.

verlet_firmware::capabilities! {
    "loop.ticks": u32 { roles: [signal], operations: [read, subscribe],
        mirror: pub(super) static TICKS [read, subscribe], }
    "loop.period": u32 { roles: [signal], unit: "us", operations: [read, subscribe],
        mirror: pub(super) static PERIOD [read, subscribe], }
    // Errors the receive driver returned since boot. The link task is the
    // only writer of all three.
    "telemetry.rx.overruns": u32 { roles: [signal], operations: [read, subscribe],
        mirror: pub(super) static RX_OVERRUNS [read, subscribe], }
    "telemetry.rx.framing": u32 { roles: [signal], operations: [read, subscribe],
        mirror: pub(super) static RX_FRAMING [read, subscribe], }
    "telemetry.rx.noise": u32 { roles: [signal], operations: [read, subscribe],
        mirror: pub(super) static RX_NOISE [read, subscribe], }
}

// What a host on the cable may use.
verlet_firmware::expose! {
    pub(super) static CATALOG;
    "loop.ticks": [read, subscribe];
    "loop.period": [read, subscribe];
    "telemetry.rx.overruns": [read, subscribe];
    "telemetry.rx.framing": [read, subscribe];
    "telemetry.rx.noise": [read, subscribe];
}
