# Use Verlet with an agent

An agent can read signals, take samples, make recordings and work in your
desktop. It joins the process that already owns the probe. This page covers
setup in 0.1.0-alpha.2, then [proposes](#proposed-clearer-agent-access)
changes that would make access easier to find and narrower to grant.

## Choose what the agent can reach

| Connection | Reaches | Can change |
| --- | --- | --- |
| `verlet mcp --sessions` | All listed sessions, with an explicit ID per call | Read-only. Sampling can increase probe traffic. |
| `verlet mcp --session <id>` | One session that you name | Nothing on the target. Samples add probe traffic. |
| `verlet mcp` | Every tab of each desktop with sharing on | Charts, watches and live parameters |
| A shell with `verlet` | Everything your account can | Parameters, recordings, sessions and the board |

Start with the session server for measurement. Use the desktop server when the
agent should see or arrange your charts. An agent with a shell can run
`verlet write` whichever server you configure, so also set the command
permissions in your agent.

## Set up

1. Install the CLI with **Settings → Command line…** or use a
   [host ZIP](release.md#install-after-publication). Check that
   `verlet --version` prints 0.1.0-alpha.2 or later.
2. Copy the [Verlet skill](../skills/verlet/SKILL.md) from the host ZIP or checkout to where
   your agent loads skills. It uses the portable `SKILL.md` format.

   ```sh
   # Claude Code, for one project
   mkdir -p /path/to/project/.claude/skills
   cp -R skills/verlet /path/to/project/.claude/skills/
   # Agents that read .agents/skills, such as Codex
   mkdir -p /path/to/project/.agents/skills
   cp -R skills/verlet /path/to/project/.agents/skills/
   ```

3. Connect one of the servers below, or let the agent use the CLI.

### Find a running session

Run `verlet doctor` to check the installed CLI, probe driver, embedded viewer,
shared sessions and desktop tabs. It opens no device and starts no service.
With `--json`, check `daemon_error`, `desktop_error` and `desktop.partial`
before assuming the lists are complete. A joined tab carries its session ID.
Private tabs show no usable ID, even with desktop sharing on.

For a bench where devices change, configure one read-only server.

```sh
claude mcp add verlet-bench -- verlet mcp --sessions
codex mcp add verlet-bench -- verlet mcp --sessions
```

Choose the command for your agent. Ask it to call `session_list`, check
the target and pass the returned `session` to each read. After reattachment
the old ID fails. The agent can call `session_list` again without restarting.
Use the single-session option below to restrict the server to one ID.

### Read one session

```sh
session=$(verlet --chip STM32H723VG --probe "$probe" --elf app.elf attach)
claude mcp add verlet-bench -- verlet mcp --session "$session"
codex mcp add verlet-bench -- verlet mcp --session "$session"
```

Run the line for your agent. The ID changes with every attachment. After a
detach, reset or flash, attach again, replace the server entry and restart it.
Until then the server still starts and lists its tools, but each call returns
`unknown_session`.

### Share the desktop

```sh
claude mcp add verlet -- verlet mcp
codex mcp add verlet -- verlet mcp
```

Then turn on **Share → Share all tabs with local apps**. This entry has no ID to
update. The switch covers every tab and every app running as you, not only the
agent you had in mind. Turn it off to revoke access.

If your agent supports a tool allowlist, allow the listing, snapshot, history
and analysis tools. Keep a prompt on `desktop_apply_parameter` and
`desktop_apply_parameter_set`. Verlet marks these two as destructive and shows
no prompt of its own.

### Other MCP clients

```json
{
  "mcpServers": {
    "verlet": { "command": "verlet", "args": ["mcp"] },
    "verlet-bench": { "command": "verlet", "args": ["mcp", "--session", "<id>"] }
  }
}
```

Keep only the entry you need. Apps started from the Dock or Start menu may
have a different PATH, so give the absolute path from `command -v verlet`.
For a probe on another machine, use `"args": ["--remote", "bench", "mcp", "--session", "<id>"]`.

To see what the agent calls, add `--trace` to the MCP server arguments, for
example `["mcp", "--trace"]`. The client receives JSON-RPC on stdout as usual.
Check its server logs for the transcript on stderr. Each completed tool call
shows selected arguments and a short result. These can include formulas,
signal values and tuning changes. Leave tracing off when sharing logs.

## Try it without a board

The host ZIP includes the demo. For a checkout, build the CLI first.

```sh
cargo build --locked -p verlet-cli --features mock
export PATH="$PWD/target/debug:$PATH"
session=$(verlet --mock --target pi-demo attach)
verlet doctor
```

Ask the agent to find the PI demo session, sample motor speed at 100 Hz and
tell you whether it settles. With session MCP alone, skip the tuning step.

If the agent has permission to use the CLI for tuning, ask it to raise
`kp` to 1.8 on the PI demo. It should show the old value before writing
and report `verified`.

Run `verlet detach "$session"` when you finish.

## Keep one probe owner

Attach once, then have the desktop, agent and shell join that session.

```sh
verlet-desktop --session "$session"
verlet watch motor.state --session "$session" --rate 100 --count 50
```

| How the device was opened | In `verlet sessions` | How an agent can reach it |
| --- | --- | --- |
| `verlet attach` | Yes | Session MCP or `--session` |
| `verlet serve` with device options | Yes, until it exits | Session MCP or `--session` |
| Desktop, **Join session** | Yes, under the CLI's ID | The session, or the tab with sharing on |
| Desktop, **Use the Verlet service** | No, it is private | The tab with sharing on |
| Desktop, default connection | No, the app owns it | The tab with sharing on |
| Another debugger or serial monitor | No | Close that tool first |

An empty session list therefore does not mean that the probe is free. A second
attachment returns `probe_busy` or `port_busy` when Verlet already owns the
device. Verlet's probe lock does not cover other debuggers.

Sharing and session access are separate. Turning sharing off does not close a
CLI session or hide it from your other processes. Turning it on does not
publish a private session.

## If the agent is stuck

| Symptom | Check |
| --- | --- |
| No views | Sharing is off, or no desktop is running. The reply is the same for both. |
| No sessions, but `probe_busy` | A desktop tab or a private session owns the probe. Share the tab, or close it and run `verlet attach`. |
| `unknown_session` | The session ended. Attach again and update the server entry. |
| `share_unavailable` | The tab closed or sharing was toggled. List the tabs again. |
| Desktop change refused | Select the tab and close any open dialog. |
| `awaiting_confirmation` | Accept or cancel the request in the desktop. |
| Unknown write result | [Check the value](parameter-tuning.md#what-can-be-edited) before another edit. |

## Proposed: clearer agent access

**Nothing in this section exists yet.** Names and labels are drafts.

The desktop still uses a single sharing switch. The proposed permissions
below would let a user grant access to charts without also enabling writes.

### Desktop access

Replace the sharing switch with **Agent access** in the toolbar. Its label shows
the current level, and opening it gives these choices.

| Level | Allows |
| --- | --- |
| **Off** (default) | Nothing |
| **View** | List tabs, snapshots, history, analysis and parameter values |
| **Arrange** | View, plus charts, cursors, formulas, new watches and prepared requests |
| **Tune** | Arrange, plus applying parameters |

- The desktop checks the level for each request and again before a write. A
  check in the MCP adapter alone would not stop another client.
- Refusals return `permission_denied` with the level needed. The agent can then
  ask for it by name.
- Lowering the level cancels requests that have not been sent. A write already
  sent may still finish, as it may today.
- The level applies to all local clients. Verlet cannot verify which program
  is calling, so a list of approved agents would promise more than it does.
- Existing users who turn sharing on keep today's behavior only by choosing
  **Tune**. The release notes must say so.

The same panel holds three actions.

- **Copy MCP configuration** copies an entry with the absolute CLI path.
- **Copy prompt for this tab** copies the tab's `share_id` and target, plus the
  session ID for a joined session.
- **Stop access** returns to Off and retires all share IDs.

While access is on, show the last request in the panel, for example
“Applied motor.config · verified” or “Added watch motor.state.speed · 100 Hz”.
Keep a prepared request visible until the user answers, and record whether they
accepted or cancelled it. The agent can then read a definite result instead of
inferring it from a cleared `pending` field.

### Private and joined sessions

A joined tab can offer **Copy session command**. A private tab should not offer
it. If publishing a private session is added later, make it a separate action
with this warning: other apps running as you can then read it, write declared
parameters, control the board and detach it. **View** is the safer way to show a
private tab to an agent.

### Open questions

- Should **View** include `desktop_read_parameter`? It sends a read to the
  target. It must not return an `edit_id` at that level.
- Should **Tune** expire after a period without use?
