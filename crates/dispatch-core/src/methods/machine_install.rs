//! `machine add --install`: copy this program to a machine over SSH, after
//! checking it can run there.

use kernel::rpc::RpcError;

/// Where `--install` puts the program, relative to the remote home.
const INSTALLED: &str = ".local/bin/dispatch-core";

/// The pipe to a machine where `--install` put the program.
pub fn installed_command(target: &str) -> Vec<String> {
    ["ssh", "-T", "--", target, INSTALLED, "connect"]
        .map(str::to_owned)
        .to_vec()
}

/// What `uname -sm` prints on a machine that can run this build.
fn this_platform() -> String {
    let os = match std::env::consts::OS {
        "macos" => "Darwin",
        "linux" => "Linux",
        "windows" => "Windows",
        other => other,
    };
    let arch = match std::env::consts::ARCH {
        "aarch64" if os == "Darwin" => "arm64",
        other => other,
    };
    format!("{os} {arch}")
}

/// The commands that copy this program to `target`, in order.
fn install_steps(target: &str, exe: &str) -> Vec<Vec<String>> {
    vec![
        ["ssh", "-T", "--", target, "mkdir", "-p", ".local/bin"]
            .map(str::to_owned)
            .to_vec(),
        vec![
            "scp".into(),
            "-q".into(),
            "--".into(),
            exe.to_owned(),
            format!("{target}:{INSTALLED}"),
        ],
    ]
}

fn run(argv: &[String]) -> Result<String, RpcError> {
    let out = crate::links::blocking(|| {
        std::process::Command::new(&argv[0])
            .args(&argv[1..])
            .output()
    })
    .map_err(|e| RpcError::internal(format!("run `{}`: {e}", argv[0])))?;
    if !out.status.success() {
        return Err(RpcError::new(
            kernel::rpc::ErrorKind::Unavailable,
            format!(
                "`{}` failed: {}",
                argv.join(" "),
                String::from_utf8_lossy(&out.stderr).trim()
            ),
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

/// Copy this program to `target`, after checking it can run there.
pub fn install(target: &str) -> Result<(), RpcError> {
    crate::cloud::check::host(target)?;
    let uname = run(&["ssh", "-T", "--", target, "uname", "-sm"].map(str::to_owned))?;
    if uname != this_platform() {
        return Err(RpcError::conflict(format!(
            "`{target}` is {uname}; this program is built for {}",
            this_platform()
        ))
        .hint("Install a dispatch-core release for that machine there instead."));
    }
    let exe = std::env::current_exe().map_err(|e| RpcError::internal(e.to_string()))?;
    for step in install_steps(target, &exe.to_string_lossy()) {
        run(&step)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn install_copies_to_the_users_bin_and_the_pipe_runs_it_there() {
        let steps = install_steps("me@box", "/opt/dispatch-core");
        assert_eq!(
            steps[0],
            ["ssh", "-T", "--", "me@box", "mkdir", "-p", ".local/bin"]
        );
        assert_eq!(
            steps[1],
            [
                "scp",
                "-q",
                "--",
                "/opt/dispatch-core",
                "me@box:.local/bin/dispatch-core"
            ]
        );
        assert_eq!(
            installed_command("me@box"),
            [
                "ssh",
                "-T",
                "--",
                "me@box",
                ".local/bin/dispatch-core",
                "connect"
            ]
        );
    }

    #[test]
    fn a_target_that_reads_as_an_option_is_never_run() {
        let err = install("-oProxyCommand=x").unwrap_err();
        assert!(err.message.contains("not an SSH host"), "{}", err.message);
    }

    #[test]
    fn this_platform_reads_like_uname() {
        let p = this_platform();
        assert!(
            ["Darwin ", "Linux ", "Windows "]
                .iter()
                .any(|os| p.starts_with(os)),
            "{p}"
        );
    }
}
