# Model view

The model view poses a small example arm from joint angle signals. It uses
the watches of a live tab or the fields of a recording. It is a prototype
with one built-in arm and never writes to a target. Build with the
`experimental-model` feature to show it in the desktop app.

![Example arm with measured and commanded poses](assets/model-dark.png)

## Try the mock arm

```sh
cargo run -p verlet-desktop --features mock,experimental-model
```

1. Choose **Try demo** on Home, then **Model** in the chart toolbar, then **Demo signals**. This
   watches six mock angles at 100 Hz and applies their calibration.
2. Drag to orbit and scroll to zoom. The arrow keys also orbit a focused
   view. Space freezes a live view and plays or pauses a recording.
3. Select a joint. Its arc runs from the dashed zero line to the measured
   angle. The arrow on the axis shows the positive end.
4. Stop `state.shoulder` in the watch table. The links from the shoulder
   outwards turn amber. Remove the watch to see them become outlines.

Choose **Charts** to return. To try replay, record the session, open the
file and choose **Model → Demo signals** again.

## Choose signals

Each joint takes a **Measured** and a **Commanded** signal. Type in the field
or press Down to list the angles. A live tab lists its watches, so choose
**Watch** in the browser first. Recordings list every matching field.
The cross clears a signal and its calibration.

The list holds numeric signals in `rad`, `deg` or `°`, and signals that
declare no unit. Choose **rad** or **deg** for an undeclared one. The joint
stays unknown until you do. A declared unit cannot be overridden.

## Calibrate a joint

The sign applies first, then the offset in degrees.

```text
joint = sign × signal + offset
```

| Joint | Axis in the parent link | Positive angle |
| --- | --- | --- |
| Yaw | +Z, up | Turns left |
| Shoulder | −Y, right | Raises the arm |
| Elbow | −Y, right | Raises the forearm |

X points forward and Y left. All angles follow the right-hand rule. At zero
the arm reaches forward along X. In the demo, the shoulder encoder reads 35°
high, so its offset is `-35`. The elbow motor turns backwards and reads zero
at 90°, so its sign is `−` and its offset is `90`.

## Read the evidence

| Drawing | Meaning |
| --- | --- |
| Solid gray | Every joint from the base to this link has a fresh measured angle. |
| Solid amber | A joint on the way holds its last angle. Its signal is stale, or its watch stopped or failed. |
| Dashed gray outline | A joint on the way is unknown and drawn at zero. |
| Purple outline | The commanded pose. Amber dashes mark a stale command. |

An angle is stale after three periods of the requested rate, with a minimum of
100 ms. An angle is unknown after a gap, before the first sample, for a
non-finite value, and for a missing signal or an invalid calibration. The
model does not reuse the sample before a gap. The commanded outline stops at
the first joint without a command. Hover a signal name for the raw value, its
source time and the gap reason.

## Time

The header shows the source timestamp of the pose. Each joint uses its last
observation at or before that time. The model neither interpolates nor
extrapolates.

- The [selected time](states.md#shared-selected-time) follows a pin or the
  active A/B cursor across pages. Pin a transition in **States**, then
  switch to **Model** to inspect the pose at that instant.
- Without a selection, the model follows the latest live observation or the
  last timestamp received on that clock up to the replay playhead.
  Freezing holds the visible history. Replay uses the full recording index.
- The first signal sets the clock. Signals on another clock are refused. If a
  watch later changes clocks, its joint reads **Different clock**.

## Limits

- The arm's shape is fixed. There is no URDF or mesh import.
- Assignments, calibration and the camera belong to the tab. A workspace file
  does not save them.
- Formulas cannot drive a joint yet. Raw encoder counts need a scale, which
  the calibration does not offer.
- Ages come from the source clock. If every signal on that clock pauses
  without a gap or an error, the time also pauses and the pose stays gray.
  Check the state column of the watch table.
- Overlapping parts can paint in the wrong order when an extreme pose drives
  one link through another.

The pose logic is in [rig.rs](../crates/verlet-desktop/src/rig.rs), the drawing in
[scene.rs](../crates/verlet-desktop/src/rig/scene.rs) and the chart board
adapter in [view/charts/rig.rs](../crates/verlet-desktop/src/view/charts/rig.rs).
Run the offscreen test on a machine with a graphics adapter.

```sh
cargo test -p verlet-desktop --features mock native_controls_for_the_model -- --ignored
```
