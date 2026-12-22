//! Capture a simulated CAN bus and decode the saved frames using only the MCAP file.
use std::{env, error::Error, num::NonZeroUsize};
use verlet_can::{
    Body, CanId, Decoded, Decoder, Description, Filter, Frame, Ring, VirtualBus, VirtualOptions,
};
use verlet_recording::{BusCapture, Recording};

fn main() -> Result<(), Box<dyn Error>> {
    let path = env::args_os().nth(1).ok_or("expected a new MCAP path")?;
    let description = Description::parse(
        r#"
        [[message]]
        capability = "bus.motor.feedback"
        id = 0x123
        length = 2
        fields = [{ name = "speed", byte = 0, type = "i16", endian = "big", unit = "rpm" }]
        "#,
    )?;
    let bus = VirtualBus::new("bench", 1_000_000);
    let mut adapter = bus.attach(VirtualOptions::default());
    let mut ring = Ring::new(NonZeroUsize::new(64).unwrap());
    let capture = BusCapture::new(adapter.info(), &[description], ring.frames(Filter::all()))?;

    for speed in [1200_i16, 600, 0, -600] {
        bus.transmit(Frame::classic(
            CanId::Standard(0x123),
            &speed.to_be_bytes(),
        )?);
        while let Some(report) = adapter.poll() {
            ring.ingest(report);
        }
        bus.advance_us(1000);
    }
    // Closing the ring lets the recorder finish once it drains the queued events.
    drop(ring);
    capture.write(&path, None, |_| false)?;

    let recording = Recording::open_buses(path)?;
    for bus in recording.buses() {
        let mut decoder = Decoder::new(bus.descriptions())?;
        for event in bus.events() {
            if let Body::Rx(frame) = event.body
                && let Some(Decoded::Record { signal, values }) = decoder.decode(&frame)
            {
                let name = &decoder.signals()[signal].capability;
                println!("{} µs  {name}  {values:?}", event.host_us);
            }
        }
    }
    Ok(())
}
