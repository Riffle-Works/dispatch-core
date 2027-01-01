//! What an agent left uncommitted, through a real core: the run commits it
//! before its checks, but for a large binary, which its log names.

use std::path::Path;

use serde_json::json;

use super::aside::{Lab, wait_until};
use super::git;

#[test]
fn a_large_binary_left_in_the_worktree_is_named_and_not_committed() {
    let lab = Lab::new(false, &[]);
    let id = lab.start("a");
    let run = lab.repo.wait_state(&id, "ready");
    let wt = Path::new(run["worktree"]["path"].as_str().unwrap());
    std::fs::write(wt.join("src/b.txt"), "b\n").unwrap();
    std::fs::write(wt.join("app.bin"), vec![0u8; 2 * 1024 * 1024]).unwrap();
    std::fs::create_dir(wt.join(".dispatch-scratch")).unwrap();
    std::fs::write(wt.join(".dispatch-scratch/a.o"), "o").unwrap();

    lab.repo
        .call("run.message", &json!({ "run": id, "text": "Look again." }));
    wait_until(|| {
        lab.repo
            .log_text(&id)
            .contains("left uncommitted, binaries over 1 MiB: app.bin (2.0 MiB)")
    });
    lab.repo.wait_state(&id, "ready");
    let base = run["worktree"]["baseSha"].as_str().unwrap();
    assert_eq!(
        git(wt, &["diff", "--name-only", base, "HEAD"]).trim(),
        "src/a.txt\nsrc/b.txt"
    );
    assert!(wt.join("app.bin").exists());
}
