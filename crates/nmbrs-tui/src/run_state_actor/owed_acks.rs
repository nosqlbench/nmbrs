// Copyright 2024-2026 Jonathan Shook
// SPDX-License-Identifier: Apache-2.0

//! The acknowledgements the actor owes once a batch is published.
//!
//! Two commands ask the actor to tell their sender something about the
//! snapshot: a [`RunStateCmd::Barrier`](super::RunStateCmd::Barrier)
//! that it holds every command sent before the barrier, and a
//! [`RunStateCmd::FrameAck`](super::RunStateCmd::FrameAck) that the
//! next frame is drawn from it. The actor applies commands in batches
//! and publishes once per batch, so for the length of a batch the
//! snapshot readers load is still the one from before it. Neither
//! promise can be kept from inside the batch: a barrier acknowledged
//! there lets its caller count phases in a snapshot that predates
//! their completion, and a redraw forced there draws that snapshot.
//!
//! So the actor only records what it owes while it applies a batch,
//! and [`OwedAcks::release`] pays it after the publish.

use std::sync::atomic::Ordering;
use std::sync::mpsc;

use super::FrameSync;

/// What the actor owes the senders of the batch it is applying.
#[derive(Default)]
pub(super) struct OwedAcks {
    /// Barriers taken from the inbox in this batch.
    barriers: Vec<mpsc::Sender<()>>,
    /// Frame acknowledgements taken from the inbox in this batch.
    frames: Vec<mpsc::Sender<()>>,
}

impl OwedAcks {
    /// Record a barrier, to be acknowledged after the publish.
    pub(super) fn barrier(&mut self, tx: mpsc::Sender<()>) {
        self.barriers.push(tx);
    }

    /// Record a frame acknowledgement, to be handed to the display
    /// thread after the publish.
    pub(super) fn frame(&mut self, tx: mpsc::Sender<()>) {
        self.frames.push(tx);
    }

    /// Pay everything owed. The caller has just published the snapshot
    /// that holds the batch these were taken from.
    ///
    /// Barriers are acknowledged here. Frame acknowledgements are for
    /// the display thread to give after it draws, so they are queued
    /// on `frame_sync` and a redraw is forced: the frame that redraw
    /// draws is of the snapshot just published, not the one before it.
    pub(super) fn release(&mut self, frame_sync: &FrameSync) {
        for tx in self.barriers.drain(..) {
            // The receiver may have timed out; nothing to tell then.
            let _ = tx.send(());
        }
        if !self.frames.is_empty() {
            frame_sync
                .pending_acks
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .append(&mut self.frames);
            frame_sync.force_redraw.store(true, Ordering::Release);
        }
    }
}
