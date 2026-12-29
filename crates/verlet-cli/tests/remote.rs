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

    /// The real CLI on both ends, with a home directory of its own.
    fn bench(dir: &Path, args: &[&str]) -> std::process::Output {
        verlet()
            .env("PATH", dir)
            .env("HOME", dir)
            .env("VERLET_REMOTE_BIN", env!("CARGO_BIN_EXE_verlet"))
            .args(args)
            .output()
            .unwrap()
    }

    fn json(output: &std::process::Output) -> serde_json::Value {
        assert!(output.status.success(), "{output:?}");
        serde_json::from_slice(&output.stdout).unwrap()
    }

    fn refused(output: &std::process::Output, code: &str) -> String {
        assert_eq!(output.status.code(), Some(1), "{output:?}");
        assert!(output.stdout.is_empty());
        let error: serde_json::Value = serde_json::from_slice(&output.stderr).unwrap();
        assert_eq!(error["code"], code, "{error}");
        error["message"].as_str().unwrap().to_owned()
    }

    #[test]
    fn staged_firmware_keeps_its_digest_and_only_named_files_are_deleted() {
        let dir = fake_ssh();
        let home = dir.path();
        let run = |args: &[&str]| bench(home, &[&["remote"], args, &["--json"]].concat());
        let image = home.join("it's firmware.elf");
        // Larger than a pipe, so that neither side can rely on its buffer.
        let bytes = [b"\x7fELF".as_slice(), &vec![7; 300_000]].concat();
        fs::write(&image, &bytes).unwrap();
        assert_eq!(json(&run(&["staged", "dev@bench"])), serde_json::json!([]));
        let stage = ["stage", "dev@bench", image.to_str().unwrap()];
        let staged = json(&run(&stage));
        assert_eq!(staged["host"], "dev@bench");
        assert_eq!(staged["bytes"], bytes.len());
        let digest = staged["sha256"].as_str().unwrap();
        let file = Path::new(staged["file"].as_str().unwrap());
        assert_eq!(fs::read(file).unwrap(), bytes);
        assert_eq!(json(&run(&stage)), staged);

        // Something that Verlet did not put there stays out of the list.
        let other = file.with_file_name("notes.elf");
        fs::write(&other, "mine").unwrap();
        let rows = json(&run(&["staged", "dev@bench"]));
        assert_eq!(rows.as_array().unwrap().len(), 1);
        assert_eq!(rows[0]["file"], staged["file"]);
        let absent = "0".repeat(64);
        let output = run(&["unstage", "dev@bench", digest, &absent]);
        refused(&output, "not_staged");
        assert!(file.exists());
        json(&run(&["unstage", "dev@bench", digest]));
        assert!(!file.exists() && other.exists());

        let text = home.join("text");
        fs::write(&text, "not firmware").unwrap();
        let output = run(&["stage", "dev@bench", text.to_str().unwrap()]);
        refused(&output, "invalid_image");
        let output = run(&["unstage", "dev@bench", "../../notes"]);
        assert_eq!(output.status.code(), Some(2), "{output:?}");
    }

    #[test]
    fn an_incomplete_upload_is_not_kept() {
        let dir = fake_ssh();
        let digest = "0".repeat(64);
        let output = bench(dir.path(), &["remote-host", "receive", "--json", &digest]);
        refused(&output, "transfer_mismatch");
        assert!(!dir.path().join(".local/state/verlet/staged").exists());
    }

    #[test]
    fn a_damaged_download_leaves_no_file() {
        let dir = fake_ssh();
        let cli = dir.path().join("damaged");
        executable(
            &cli,
            "#!/bin/sh\nprintf '{\"bytes\":5,\"sha256\":\"00\"}\\nabc'\n",
        );
        let output = dir.path().join("run.mcap");
        let result = verlet()
            .env("PATH", dir.path())
            .env("VERLET_REMOTE_BIN", &cli)
            .args(["remote", "fetch", "dev@bench", "/run.mcap", "--json", "-o"])
            .arg(&output)
            .output()
            .unwrap();
        refused(&result, "transfer_mismatch");
        let names = fs::read_dir(dir.path()).unwrap();
        let mut names: Vec<_> = names.map(|e| e.unwrap().file_name()).collect();
        names.sort();
        assert_eq!(names, ["damaged", "ssh"]);
    }

    #[test]
    fn failures_of_ssh_and_of_an_old_cli_are_explained() {
        let dir = fake_ssh();
        let cli = dir.path().join("other");
        let run = || {
            verlet()
                .env("PATH", dir.path())
                .env("VERLET_REMOTE_BIN", &cli)
                .args(["remote", "staged", "dev@bench", "--json"])
                .output()
                .unwrap()
        };
        executable(
            &cli,
            r#"#!/bin/sh
echo '{"code":"invalid_arguments","message":"unrecognized subcommand '"'remote-host'"'"}' >&2
exit 2
"#,
        );
        assert!(refused(&run(), "remote_error").contains("too old"));
        executable(&cli, "#!/bin/sh\necho 'Permission denied' >&2\nexit 255\n");
        assert!(refused(&run(), "remote_error").contains("Permission denied"));
        executable(&cli, "#!/bin/sh\necho welcome\n");
        assert!(refused(&run(), "remote_error").contains("login script"));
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
