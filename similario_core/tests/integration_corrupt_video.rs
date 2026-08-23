#![expect(clippy::unwrap_used, reason = "test code")]
#![expect(clippy::print_stdout, reason = "test diagnostics")]
//! Integration test: verifies that a corrupt/partially-corrupt video never
//! hangs the extraction pipeline, regardless of whether it ultimately
//! succeeds (degraded output) or errors out.
//!
//! Requires `tests/videos/` to be populated first via:
//!   just prepare-test-videos

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::Duration;

use similario_core::{ScanOutcome, SignatureConfig, collect_video_files, compute_signatures};

fn videos_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .join("tests/videos")
}

/// Runs `compute_signatures` on a background thread and fails the test if it
/// doesn't return within `bound` instead of hanging the test runner
fn compute_signatures_bounded(paths: Vec<PathBuf>, sig_config: SignatureConfig, bound: Duration) -> Vec<ScanOutcome> {
    let stop = Arc::new(AtomicBool::new(false));
    let stop_for_thread = Arc::clone(&stop);
    let (tx, rx) = mpsc::channel();

    thread::spawn(move || {
        let outcomes = compute_signatures(&paths, &sig_config, false, &stop_for_thread, |_, _| {});
        let _ = tx.send(outcomes);
    });

    match rx.recv_timeout(bound) {
        Ok(outcomes) => outcomes,
        Err(mpsc::RecvTimeoutError::Timeout) => {
            stop.store(true, std::sync::atomic::Ordering::Relaxed);
            let _ = rx.recv_timeout(Duration::from_secs(5));
            panic!("compute_signatures did not return within {bound:?} - extraction likely hung on a corrupt file");
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            panic!("compute_signatures worker thread panicked");
        }
    }
}

#[test]
fn test_corrupt_video_does_not_hang_pipeline() {
    let dir = videos_dir();
    assert!(
        dir.exists(),
        "Test videos not found at {}. Run `just prepare-test-videos` first.",
        dir.display()
    );

    let paths = collect_video_files(&dir, |_| {});
    assert!(
        paths.len() >= 8,
        "Expected at least 8 video files, found {}",
        paths.len()
    );
    let corrupt: Vec<PathBuf> = paths
        .into_iter()
        .filter(|p| {
            let stem = p.file_stem().unwrap().to_str().unwrap();
            stem.ends_with("_corrupt") || stem.ends_with("_corrupt_header") || stem.ends_with("_truncated")
        })
        .collect();

    assert!(
        !corrupt.is_empty(),
        "No *_corrupt.mp4 fixtures found at {}. Run `just prepare-test-videos` first.",
        dir.display()
    );

    let sig_config = SignatureConfig::default();
    let outcomes = compute_signatures_bounded(corrupt.clone(), sig_config, Duration::from_secs(120));

    assert_eq!(
        outcomes.len(),
        corrupt.len(),
        "expected one outcome per corrupt fixture"
    );

    for outcome in &outcomes {
        match outcome {
            ScanOutcome::Computed(outcome) => {
                let stem = outcome.path.file_stem().unwrap().to_str().unwrap();

                // distributed corruption can still produce a degraded output
                assert!(
                    stem.ends_with("_corrupt"),
                    "unexpectedly produced a signature for a fixture that should be unrecoverable: {}",
                    outcome.path.display()
                );
                println!(
                    "corrupt fixture processed successfully (degraded output): {}",
                    outcome.path.display()
                );
            }
            ScanOutcome::Cached(_) => {
                panic!("corrupt fixture unexpectedly hit the cache on a clean test run");
            }
            ScanOutcome::Error(path, _) => {
                println!("corrupt fixture errored as expected: {}", path.display());
            }
        }
    }
}
