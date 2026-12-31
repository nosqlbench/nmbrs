// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! `docs/guide/plot_reference.yaml` is the plot DSL's reference: a
//! workload whose report holds one plot for each directive, which the
//! plot help sends its reader to. This test runs it against the real
//! binary and fails when a plot in it does not draw, so the reference
//! cannot drift from the renderer it documents.
//!
//! The render checked is the one a run makes when it ends, which is a
//! render from the session and not from the workload file. One plot
//! of the reference sets the image's size, so the test also holds
//! that a style written in a workload reaches a render from the
//! session (SRD-46 "Persistence").
//!
//! Everything runs in a sandbox under the redirected `TMPDIR`
//! (`target/test-tmp`): the working directory and the session
//! directory both.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// The reference workload, where the repository keeps it.
fn reference() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/guide/plot_reference.yaml")
}

/// A directory of this test's own, removed on drop.
struct Sandbox {
    root: PathBuf,
}

impl Sandbox {
    fn new() -> Self {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "nmbrs-plot-reference-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&root).expect("create sandbox");
        Self { root }
    }

    fn session(&self) -> PathBuf {
        self.root.join("session")
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// The width and height a PNG file declares.
fn png_size(path: &Path) -> (u32, u32) {
    let bytes = std::fs::read(path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()));
    assert_eq!(&bytes[1..4], b"PNG", "{} is not a PNG", path.display());
    let be = |at: usize| u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap());
    (be(16), be(20))
}

#[test]
fn every_plot_of_the_reference_draws() {
    let source = std::fs::read_to_string(reference()).expect("read the plot reference");
    let plots: Vec<&str> = source
        .lines()
        .filter_map(|line| line.trim_start().strip_prefix("plot "))
        .map(str::trim)
        .collect();
    assert!(
        plots.len() >= 50,
        "the reference holds a plot for each directive: {plots:?}"
    );

    let sb = Sandbox::new();
    let run = Command::new(env!("CARGO_BIN_EXE_nmbrs"))
        .arg("run")
        .arg(format!("workload={}", reference().display()))
        .arg("--session-path")
        .arg(sb.session())
        .current_dir(&sb.root)
        .env_remove("NMBRS_SESSION_PATH")
        .stdin(Stdio::null())
        .output()
        .expect("spawn nmbrs");
    let said = String::from_utf8_lossy(&run.stderr).into_owned();
    assert!(run.status.success(), "{said}");

    let refused: Vec<&str> = said
        .lines()
        .filter(|line| line.contains("failed:") || line.contains("has no data"))
        .collect();
    assert!(refused.is_empty(), "{refused:#?}");
    assert!(said.contains("; 0 failure(s)"), "{said}");
    for plot in &plots {
        let image = sb.session().join(format!("{plot}_plot.png"));
        assert!(image.exists(), "`{plot}` drew no image");
    }

    // A style the workload writes reaches the render from the session.
    assert_eq!(
        png_size(&sb.session().join("p47_dimensions_plot.png")),
        (1200, 400)
    );
    assert_eq!(
        png_size(&sb.session().join("p01_minimal_plot.png")),
        (1024, 640)
    );
}
