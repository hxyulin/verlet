# Command line and updates

For the first alpha, follow [the ZIP instructions](install.md). In the
development build, choose **Command line…** on first launch or open
**Settings → Command line…** later. Check the destination and choose
**Install command** to confirm. The
standalone macOS and Windows apps include the matching CLI and its web
viewer. Installation needs no network connection. It leaves sharing and
running sessions alone.

## macOS

Move Verlet.app into `/Applications` or `~/Applications` and reopen it.
Verlet creates `~/.local/bin/verlet` as a link to the command inside the app.
Replacing the app at the same path updates the CLI. After moving the app,
choose **Repair link** in its new location.

If your terminal cannot find the command, run the following in that terminal.
Verlet leaves your shell startup files alone.

```sh
export PATH="$HOME/.local/bin:$PATH"
verlet --version
```

## Windows

The portable app extracts `%LOCALAPPDATA%\Programs\Verlet\bin\verlet.exe`.
Leave **Add this folder to my user PATH** checked to run `verlet` by name.
Open a new terminal and run `verlet --version`. If you skipped this step,
reopen **Command line…** and choose **Add to user PATH**.

After replacing the desktop app, choose **Update command** to install its
matching CLI. If Windows reports that the command is in use, finish any
recordings and close the processes using the CLI before retrying.

## Other installations and removal

The [host ZIP](install.md) contains the CLI alongside the desktop executable.
When the desktop finds a command beside it, it shows the path and a test
command to run from that directory. It leaves that file alone. Linux packages
and source builds without a nearby command offer **Open downloads**.

If a command already occupies Verlet's install location, choose **Replace
command…**. Review the location and backup path, then choose **Replace
command**. Cancel leaves both paths alone. Verlet keeps the old command
beside the new one as `verlet.previous` or `verlet.exe.previous`, adding
a number if needed. On macOS, replacing a link saves the link and leaves
its target alone. To undo the change, remove the managed command and
rename the backup to the original name.

If another command elsewhere on PATH takes precedence, Verlet shows its
location. Manage that copy with its original installer, such as Cargo,
or change PATH before trying again. A terminal can have a
different PATH. Use `command -v verlet` or PowerShell's `Get-Command verlet`
to check which copy it runs.

Choose **Remove command…** and confirm to remove a managed command. Verlet
checks the link target on macOS or the executable checksum on Windows against
its install receipt. On Windows it also removes the unchanged PATH entry
it added. The desktop app and workspace files stay in place.

## Check for updates

The default **Notify** setting checks GitHub on launch after you finish or
skip the guide or open a tab, at most once a day. A new version appears beside
the Settings gear. Select the version, then **View release** in Settings to see what changed.
**Off** stops automatic checks. Neither option downloads packages.

Choose **Auto download** in a standalone macOS app, Windows portable app
or Linux AppImage to fetch a DMG, EXE or AppImage in the background.
Verlet checks the [release signature](release.md#release-signing) and
the package checksum before offering **Show file**. Open Settings to
see progress, cancel a download or retry a failure. Switching back to
Notify or Off cancels a pending download. Previously verified files stay
in the local update folder beside `desktop.json` until the next download.

Install manually. On macOS, quit Verlet, open the DMG, drag Verlet.app
onto Applications and eject the disk image. On Windows, quit before
replacing your portable executable. On Linux, mark the AppImage executable.
For Debian, host ZIPs and source builds, use your original installation method.

**Settings → Check for updates…** checks the latest 100
[GitHub releases](https://github.com/hxyulin/verlet/releases) on request.
Verlet looks for a newer version with an uploaded host ZIP for your OS and
CPU. Alpha builds include prereleases. Stable builds only suggest stable
releases. **View release** opens the release page in your browser.
A manual check also starts the download when Auto download is selected.
Verlet never runs the package, restarts the desktop or stops a session.
