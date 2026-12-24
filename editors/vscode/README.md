# Verlet for VS Code

Replay [Verlet](https://github.com/hxyulin/verlet) recordings beside your
source code. The extension opens files and does not connect to a board.

Right-click an `.mcap` file and choose **Open in Verlet**, or run that
command from the Command Palette. **Reopen Editor With…** also lists
**Verlet Replay**. Other extensions keep their claim on `.mcap` files. To
always use Verlet, add this to your settings:

```json
"workbench.editorAssociations": { "*.mcap": "verlet.replay" }
```

The viewer needs WebGPU. Without it, the editor replays one signal and says
why. The **Verlet** output channel has the same message.

A recording can be up to 128 MiB. The [viewer guide](https://hxyulin.github.io/verlet/docs/web.html)
describes the charts, measurements and task timeline.
