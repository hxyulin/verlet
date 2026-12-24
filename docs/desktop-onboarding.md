# Desktop onboarding

See [Guided motor demo](desktop-startup.md#guided-motor-demo) for the steps
in the app. To try the guide from a checkout, run
`cargo run -p verlet-desktop --features mock`. A build without `mock` keeps
Welcome, Connect and Open, and omits the simulated motor.

## When Welcome appears

An ordinary first launch shows Welcome if there is no session to resume.
A file argument or `--session` goes straight to that work. Opening a tab,
skipping, ending or completing the guide sets the existing `guided`
preference. Quitting partway through leaves it unset. No step number is saved.

**Welcome to Verlet** on Home and in the native Help menu opens the same
page over the current view. Reopening it leaves `guided` and the resume
choice alone. Escape first cancels an active drag or closes a picker or
dialog. Leaving the guide restores the view and focus underneath it.

## How tasks advance

The private workspace starts with one chart showing `motor.state.speed`.
It also watches `command` and the trial data from the PI tuning demo. Each
task checks what the workspace shows, so the user can use a pointer or
keyboard to reach the same result.

| Task | Available controls | Completion |
| --- | --- | --- |
| Compare | Drag `command` from the Browser or choose it in **+ Trace** | One chart shows both speed and command. |
| Freeze | **Freeze** becomes available after a complete trial | The workspace holds a frozen snapshot while the motor keeps running. |
| Read | The guide marks the peak and reports both speeds. **Live** resumes the chart. | The workspace follows live data again. |

A trial takes 1.5 seconds. The first complete one can take 3 seconds if
the simulation starts partway through a run. On Freeze, `Compare::found`
identifies the latest complete trial in the frozen history. The marker,
peak speed and requested speed come from that trial. If samples stop or
no trial completes within 6 seconds, the user can restart or end the guide.

Finishing shuts down the simulation. **Explore the demo** opens a fresh PI
demo in a regular tab where the user can change gains.

## Keeping real work separate

`Desk::intro` holds Welcome, the guide or the result. The guide owns another
`Entity<Desk>` with its own runtime, watch budget and pump. It has no
preferences path, autosave task or inspection server. Keeping it out of the
normal tab list also keeps it out of recent files, layout recovery and
session sharing.

The application's wake handler refreshes both desks. Existing sessions and
recordings keep running. The guide reports a lost connection or a recording
that ended behind it. Closing the guide drops its runtime.

The lesson uses the normal Browser, trace picker, plot and Freeze control.
`Workspace::gate` makes unrelated controls inert and dims them to 42%.
Gate siblings separately so the chart can still receive drops. The tree
handles Space on its container, so `toggle_plot` also checks for a lesson.
While the guide is active, menu commands, shortcuts, file drops and shared
control requests cannot change the workspace.

## Showing an action

A separate RXUI view draws the pointer, halo and drop outline. It reads
each target's visible bounds from an `AnchorHandle` as the window changes.
Freeze has a wrapper with its own anchor because a compact toolbar also
needs an anchor for the tooltip. Missing bounds hide the demonstration.

The overlay ignores pointer events and stays out of the accessibility tree.
It never moves the system pointer or generates input. A key or press cancels
the demonstration. **Show me** plays it again. Two misplaced presses also
replay it, and each task allows one replay after 14 idle seconds.

With reduced motion, numbered markers and an outline show the drag path.
Each task announces its instructions through a polite live region. Keyboard
users get focus on **+ Trace**, **Freeze** or **Live**. Pointer users get
focus on the task text.

## Checks

Run the interaction tests with
`cargo test -p verlet-desktop --features mock --bin verlet-desktop -- onboarding`.
They cover keyboard and pointer use, Escape, isolation, interruptions and
restarting a stalled simulation.

With a GPU adapter and system fonts, run
`cargo test -p verlet-desktop --features mock --bin verlet-desktop -- native_guide_from_welcome_to_the_end --ignored`.
This renders the guide at 960 × 660 in light, dark and high contrast.
Set `VERLET_UI_FRAMES` to an existing directory to keep the raw frames.
