//! Exercise the SSH boundary without a network connection or a probe.

use std::process::Command;

fn verlet() -> Command {
    let mut cli = Command::new(env!("CARGO_BIN_EXE_verlet"));
    cli.env_remove("VERLET_REMOTE_BIN").env("PATH", "");
    cli
}

#[test]
fn invalid_destinations_and_misplaced_flags_never_run_locally() {
    for args in [
        &["--remote=", "targets", "--json"][..],
        &["--remote=-V", "targets", "--json"],
        &["--remote", "bench -v", "targets", "--json"],
        &["--remote", "bench;echo", "targets", "--json"],
        &[
            "--target", "board", "--remote", "bench", "targets", "--json",
        ],
        &["--remote", "one", "--remote", "two", "targets", "--json"],
    ] {
        let output = verlet().args(args).output().unwrap();
        assert_eq!(output.status.code(), Some(2), "{args:?}: {output:?}");
        assert!(output.stdout.is_empty());
        let error: serde_json::Value = serde_json::from_slice(&output.stderr).unwrap();
        assert_eq!(error["code"], "invalid_arguments");
    }
}

#[cfg(unix)]
mod unix {
    use super::*;
    use std::fs;
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;
    use std::process::Stdio;

    fn executable(path: &Path, script: &str) {
        fs::write(path, script).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    }

    fn fake_ssh() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        executable(
            &dir.path().join("ssh"),
            r#"#!/bin/sh
set -eu
test "$1" = -T
while test "$1" != --; do shift; done
test "$#" = 3
test "$2" = dev@bench
exec /bin/sh -c "$3"
"#,
        );
        dir
    }

    #[test]
    fn arguments_round_trip_through_the_login_shell_and_status_is_preserved() {
        let dir = fake_ssh();
        let path = dir.path().join("tool's path");
        executable(
            &path,
            r#"#!/bin/sh
printf '%s\0' "$@"
echo 'remote failure' >&2
exit 23
"#,
        );
        let args = [
            "--elf",
            "a b' \"$(echo surprise)\";\nfile.elf",
            "symbols",
            "",
            "--json",
        ];
        let output = verlet()
            .env("PATH", dir.path())
            .env("VERLET_REMOTE_BIN", path)
            .arg("--remote=dev@bench")
            .args(args)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(23), "{output:?}");
        assert_eq!(output.stdout, format!("{}\0", args.join("\0")).as_bytes());
        assert_eq!(output.stderr, b"remote failure\n");
    }

    #[test]
    fn version_and_feature_flags_belong_to_the_remote_cli() {
        let dir = fake_ssh();
        executable(
            &dir.path().join("verlet"),
            "#!/bin/sh\nprintf '%s\\n' \"$@\"\n",
        );
        for args in [
            &["--version"][..],
            &["--remote-only-feature", "watch", "--", "--remote=literal"],
        ] {
            let output = verlet()
                .env("PATH", dir.path())
                .args(["--remote", "dev@bench"])
                .args(args)
                .output()
                .unwrap();
            assert!(output.status.success(), "{output:?}");
            assert_eq!(output.stdout, format!("{}\n", args.join("\n")).as_bytes());
        }
    }

    #[test]
    fn mcp_stdio_has_no_local_banner_or_framing() {
        let dir = fake_ssh();
        executable(
            &dir.path().join("verlet"),
            r#"#!/bin/sh
test "$#" = 1 && test "$1" = mcp || exit 7
exec /bin/cat
"#,
        );
        let mut child = verlet()
            .env("PATH", dir.path())
            .args(["--remote", "dev@bench", "mcp"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let request = b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}\n";
        child.stdin.take().unwrap().write_all(request).unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(output.status.success(), "{output:?}");
        assert!(output.stderr.is_empty());
        assert_eq!(output.stdout, request);
    }
}
