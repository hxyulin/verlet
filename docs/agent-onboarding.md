# Use Verlet with an agent

An agent can read signals, take samples, make recordings and work in your
desktop. It joins the process that already owns the probe. This page covers
setup in 0.1.0-alpha.2, then [proposes](#proposed-clearer-agent-access)
changes that would make access easier to find and narrower to grant.

## Choose what the agent can reach

| Connection | Reaches | Can change |
| --- | --- | --- |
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
2. Copy the [Verlet skill](../skills/verlet/SKILL.md) from a checkout to where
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

## Try it without a board

From a checkout, build the CLI with the mock and put it on your PATH.

```sh
cargo build --locked -p verlet-cli --features mock
export PATH="$PWD/target/debug:$PATH"
session=$(verlet --mock --target pi-demo attach)
verlet sessions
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

### What gets in the way

1. **Finding the target takes two lists.** `verlet sessions` and
   `verlet desktop list` do not refer to each other. A tab row has no target or
   session, so an agent cannot tell that both show one board.
2. **Empty replies do not explain themselves.** “Sharing is off”, “no desktop”
   and “a private session has the probe” look alike.
3. **Session MCP is tied to an ID.** The agent cannot find a session with it,
   and every reset or flash means editing the configuration.
4. **Sharing has one level.** To let an agent look at a chart, you also let
   every local app apply parameters.
5. **The Share dialog lacks client activity.** It explains the permissions
   but does not show what a client just did.

### Discovery

**Name the owner in every tab row.** Add these fields to the desktop list and
snapshot, with sharing still required to see them:

```json
{
  "share_id": "<uuid>",
  "target": "bench",
  "owner": "joined_service",
  "session": "<session-id>"
}
```

`owner` is `desktop`, `private_service`, `joined_service` or `none`. Include
`session` only for `joined_service`. Other clients cannot open a private
session, so its ID would only mislead them.

**Let one MCP server list sessions.** Add `verlet mcp --sessions`. It offers
`session_list` and the five current read-only tools with a required `session`
argument. The configuration then survives a new attachment. The agent must
name the new ID in each call, so it never follows a replacement board
silently. Keep `--session <id>` for access to exactly one session.

**Return the next step.** Give each empty list a `hint` code with text:

| Hint | Meaning |
| --- | --- |
| `no_shared_desktop` | No desktop is sharing. Ask the user to turn it on if one is open. |
| `no_user_sessions` | No session is listed. A private owner may still hold a device. |
| `session_ended` | This server's session is gone. List sessions or attach again. |

Do not report hidden desktops or private sessions. A client learns that
somebody owns a device only from `probe_busy`, as it does today. If the owner
is a listed session, `probe_busy` should include its ID.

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

### Order of work

| Step | Change | Done when |
| --- | --- | --- |
| 1 | `owner`, `target` and `session` in tab rows. Hints on empty lists. | An agent matches a joined tab to its CLI session without asking. |
| 2 | `verlet mcp --sessions` | A server works after detach and reattach without a configuration change. Calls with the old ID fail. |
| 3 | Access levels checked in the desktop | A View client gets `permission_denied` for each change through both MCP and the CLI. |
| 4 | **Agent access** panel and copy actions | A new user connects an agent to the PI demo without opening the docs. |
| 5 | Final state for prepared requests | Accepted and cancelled requests return different results. |

Step 1 fixes the most confusing case and changes no permissions. Step 3 should
ship before step 4, so the panel never offers a level that Verlet does not
enforce.

### Open questions

- Should **View** include `desktop_read_parameter`? It sends a read to the
  target. It must not return an `edit_id` at that level.
- Should **Tune** expire after a period without use?
- Should release ZIPs include the skill, so its version matches the CLI?
