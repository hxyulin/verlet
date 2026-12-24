# Verlet for VS Code

The [Verlet](https://github.com/hxyulin/verlet) workbench beside your source
code: plot live signals, tune parameters, record, and replay the recordings.

## Work with a board

Run **Verlet: Open Workbench** and choose **Connect a board…** or
**Join a session…**. The extension starts `verlet host`, which reaches the
probes and serial ports of the machine that holds the workspace. Set
`verlet.cliPath` if `verlet` is not in the extension or on `PATH`.

A session outlives its tab. Close the tab and open the workbench again to
continue, also with a recording that still runs. The window's own sessions end
with the window. Sessions that the CLI or the desktop shares go on.

Boards need a [trusted workspace](https://code.visualstudio.com/docs/editor/workspace-trust)
on disk. **Board** reads memory, registers and faults, and flashes an ELF after
you review it. **Build firmware…** runs the build on the machine that holds the
workspace. Click a line of a backtrace to open its source.

Stop a CAN recording before you close its tab. The file is written when you
stop.

Turn on **Share** to let `verlet desktop` and AI agents inspect the charts and
drafts of this view.

## Open files

Right-click an `.mcap`, `.elf` or `.verlet.toml` file and choose **Open in
Verlet**. Other extensions keep their claim on `.mcap` files. To always use
Verlet, add this to your settings:

```json
"workbench.editorAssociations": { "*.mcap": "verlet.replay" }
```

A file can be up to 128 MiB. The workbench needs WebGPU. The **Verlet** output
channel lists its errors.
