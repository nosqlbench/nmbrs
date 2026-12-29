// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! What the run-state actor's acknowledgements promise about the
//! snapshot a reader loads next.
//!
//! The actor applies commands to a private `RunState` and publishes a
//! snapshot of it after each batch. Two commands ask it to tell the
//! sender when that has happened: the queue barrier
//! (`RunStateHandle::drain_barrier`), which the post-run reporter waits
//! on before it counts phases, and the frame acknowledgement
//! (`RunStateHandle::flush_frame`), which forces a redraw. Each is a
//! promise about the PUBLISHED snapshot, so each has to be kept after
//! the publish: an acknowledgement given while the batch is only
//! applied lets the reader load the snapshot from before it. That is
//! how a run whose phases had all completed came to count some of them
//! as never executed, and to exit with the status that says so.
//!
//! The state here is made wide on purpose. Publishing is a deep clone,
//! so a wide state keeps the actor between "applied" and "published"
//! for far longer than it takes the waiting thread to wake and load.

use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use nmbrs_tui::run_state_actor::{RunStateCmd, spawn_run_state_actor};
use nmbrs_tui::state::RunState;

/// Phases in the state under test: enough that one publish is slow
/// beside a thread wake-up.
const PHASES: usize = 2_000;

/// Rounds of send-then-wait each test runs.
const ROUNDS: usize = 200;

/// A run state with [`PHASES`] pending phases.
fn wide_state() -> RunState {
    let mut state = RunState::new("t", "default", "stdout");
    for i in 0..PHASES {
        state.add_phase(&format!("phase_{i}"), "", 0);
    }
    state
}

/// The command a round sends: it leaves `mark` in the state where a
/// snapshot shows it.
fn mark(mark: &str) -> RunStateCmd {
    RunStateCmd::SetMeta {
        profiler: Some(mark.to_string()),
        limit: None,
    }
}

/// A barrier that has been acknowledged means the snapshot holds every
/// command sent before it.
#[test]
fn a_drained_barrier_means_the_snapshot_holds_what_was_sent_before_it() {
    let (handle, join) = spawn_run_state_actor(wide_state());

    for round in 0..ROUNDS {
        let sent = format!("round {round}");
        handle.send(mark(&sent));
        assert!(
            handle.drain_barrier(Duration::from_secs(30)),
            "round {round}: the actor did not acknowledge the barrier"
        );
        assert_eq!(
            handle.load().profiler,
            sent,
            "round {round}: the barrier was acknowledged, but the snapshot is the one \
             from before the command sent ahead of it"
        );
    }

    drop(handle);
    join.join().expect("actor thread");
}

/// A forced redraw is asked for only once the snapshot it will be drawn
/// from holds every command sent before the frame acknowledgement.
#[test]
fn a_forced_redraw_is_asked_for_after_the_snapshot_it_draws() {
    let (handle, join) = spawn_run_state_actor(wide_state());
    let frame_sync = handle.frame_sync();

    for round in 0..ROUNDS {
        let sent = format!("round {round}");
        handle.send(mark(&sent));
        let (tx, _rx) = std::sync::mpsc::channel::<()>();
        handle.send(RunStateCmd::FrameAck(tx));

        // Stand in for the display thread: the moment a redraw is asked
        // for, load the snapshot the frame would be drawn from.
        let deadline = Instant::now() + Duration::from_secs(30);
        while !frame_sync.force_redraw.load(Ordering::Acquire) {
            assert!(
                Instant::now() < deadline,
                "round {round}: no redraw was asked for"
            );
            std::hint::spin_loop();
        }
        assert_eq!(
            handle.load().profiler,
            sent,
            "round {round}: a redraw was asked for, but the snapshot it would draw is \
             the one from before the command sent ahead of it"
        );
        // The frame is "drawn": acknowledge, as the display thread does.
        frame_sync.signal_post_draw();
    }

    drop(handle);
    join.join().expect("actor thread");
}
