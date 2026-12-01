// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! D2 v0.10.1 placementcost/poll.go cancellation and its 64-item interval.
//! A nil Done channel calls `error` at every poll. A Done channel is sampled
//! every 64 checks; `entry` always samples. Uncanceled results do not depend
//! on polling.

use super::limits::{Context, Error};

#[derive(Clone, Copy)]
pub(super) struct ScoreContext<'a> {
    context: Option<&'a dyn Context>,
    preparation_polls: Option<&'a std::cell::Cell<usize>>,
    /// Go `scoringPoll.done != nil`, captured once. The channel itself is
    /// re-read only on a sample.
    sample_done: bool,
}

impl<'a> ScoreContext<'a> {
    pub(super) fn new(context: &'a dyn Context) -> Self {
        Self {
            context: Some(context),
            preparation_polls: None,
            sample_done: context.done().is_some(),
        }
    }

    /// Legacy numeric callers have not yet acquired an operation context.
    /// Their wrappers reuse the same kernel without constructing diagnostics.
    pub(super) fn none() -> Self {
        Self {
            context: None,
            preparation_polls: None,
            sample_done: false,
        }
    }

    pub(super) fn counted<'b>(self, polls: &'b std::cell::Cell<usize>) -> ScoreContext<'b>
    where
        'a: 'b,
    {
        ScoreContext {
            context: self.context,
            preparation_polls: Some(polls),
            sample_done: self.sample_done,
        }
    }

    /// No context and no poll counter: every poll is a no-op.
    pub(super) fn is_none(self) -> bool {
        self.context.is_none() && self.preparation_polls.is_none()
    }

    /// Polls through this context cannot mutate the owner being scored:
    /// no context at all, or one with `stable_sized_owner()`.
    pub(super) fn stable_owner(self) -> bool {
        self.context.is_none_or(Context::stable_sized_owner)
    }

    fn count_poll(self) {
        if let Some(polls) = self.preparation_polls {
            polls.set(polls.get() + 1);
        }
    }

    /// One polling point. A nil Done channel calls `error` every time; a
    /// Done channel samples every [`SCORING_SAMPLE_INTERVAL`] checks
    /// (`scoringPoll.check`).
    #[inline]
    pub(super) fn check(self) -> Result<(), Error> {
        self.count_poll();
        if !done_channel_due(self.sample_done) {
            return Ok(());
        }
        self.poll_error()
    }

    /// The polling point at the start of a top-level scoring call. It always
    /// observes cancellation and resets the Done-channel sample window
    /// (`scoringPoll.entry`).
    #[inline]
    pub(super) fn entry(self) -> Result<(), Error> {
        self.count_poll();
        if self.sample_done {
            reset_done_sample();
        }
        self.poll_error()
    }

    #[inline]
    fn poll_error(self) -> Result<(), Error> {
        if let Some(cause) = self.context.and_then(Context::error) {
            return Err(Error::Context {
                location: "EdgeLength".into(),
                cause,
            });
        }
        Ok(())
    }

    /// Exclusive source callback dispatch, with no frame or field lock held.
    /// Diagnostic owner access is compiled out of ordinary builds. Done-channel
    /// sampling matches `check`.
    pub(super) fn check_with_owner(self, owner: &mut super::ArenaGraph) -> Result<(), Error> {
        self.count_poll();
        if !done_channel_due(self.sample_done) {
            return Ok(());
        }
        self.poll_error_with_owner(owner)
    }

    /// `scoringPoll.entry` for an owner-mutating poll. Always observes, and
    /// resets the Done-channel window.
    pub(super) fn entry_with_owner(self, owner: &mut super::ArenaGraph) -> Result<(), Error> {
        self.count_poll();
        if self.sample_done {
            reset_done_sample();
        }
        self.poll_error_with_owner(owner)
    }

    fn poll_error_with_owner(self, owner: &mut super::ArenaGraph) -> Result<(), Error> {
        #[cfg(feature = "diagnostic-traces")]
        let cause = self
            .context
            .and_then(|context| context.error_with_owner(owner));
        #[cfg(not(feature = "diagnostic-traces"))]
        let cause = {
            let _ = owner;
            self.context.and_then(Context::error)
        };
        if let Some(cause) = cause {
            return Err(Error::Context {
                location: "EdgeLength".into(),
                cause,
            });
        }
        Ok(())
    }

    #[cfg(feature = "diagnostic-traces")]
    pub(super) fn observe(
        self,
        graph: &super::ArenaGraph,
        site: &'static str,
        node: Option<crate::NodeId>,
        iteration: Option<usize>,
    ) {
        if let Some(context) = self.context {
            context.scoring_state(graph, site, node, iteration);
        }
    }

    #[cfg(feature = "diagnostic-traces")]
    pub(super) fn observe_obstruction_set(self, set_index: usize) {
        if let Some(context) = self.context {
            context.scoring_obstruction_set(set_index);
        }
    }

    #[cfg(feature = "diagnostic-traces")]
    pub(super) fn observe_obstruction_inventory(
        self,
        graph: &super::ArenaGraph,
        scoring_node: crate::NodeId,
        inventory: &super::OrderedObstructionInventory,
    ) {
        if let Some(context) = self.context {
            context.scoring_obstruction_inventory(graph, scoring_node, inventory);
        }
    }

    #[cfg(feature = "diagnostic-traces")]
    pub(super) fn observe_owner_obstruction_inventory(
        self,
        frame: &super::OwnerScoreFrame<'_>,
        scoring_local: crate::NodeId,
        node_replacement: crate::NodeId,
        adjacent_replacement: crate::NodeId,
        sets: &[super::OwnerObstructionSet],
    ) {
        if let Some(context) = self.context {
            context.scoring_owner_obstruction_inventory(
                frame,
                scoring_local,
                node_replacement,
                adjacent_replacement,
                sets,
            );
        }
    }
}

/// Go `scoringSampleInterval`: a Done-channel context may pass this many
/// checks between channel samples.
const SCORING_SAMPLE_INTERVAL: u32 = 64;

std::thread_local! {
    /// Checks since the last Done-channel sample on this thread. A scoring
    /// poll belongs to one goroutine; nested evaluations share the window the
    /// way one `scoringPoll` does.
    static SCORING_SAMPLE_PENDING: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

#[inline]
fn done_channel_due(sample_done: bool) -> bool {
    if !sample_done {
        return true;
    }
    SCORING_SAMPLE_PENDING.with(|pending| {
        let next = pending.get() + 1;
        if next < SCORING_SAMPLE_INTERVAL {
            pending.set(next);
            false
        } else {
            pending.set(0);
            true
        }
    })
}

#[inline]
fn reset_done_sample() {
    SCORING_SAMPLE_PENDING.with(|pending| pending.set(0));
}

// All diagnostic arguments disappear at compile time. Every real error poll
// keeps the same EdgeLength prefix, including polling on a nil Done channel.
macro_rules! score_poll {
    ($context:expr, $graph:expr, $site:expr, $node:expr, $iteration:expr) => {{
        #[cfg(feature = "diagnostic-traces")]
        $context.observe($graph, $site, $node, $iteration);
        $context.check()
    }};
}
pub(super) use score_poll;

macro_rules! score_entry {
    ($context:expr, $graph:expr, $site:expr, $node:expr, $iteration:expr) => {{
        #[cfg(feature = "diagnostic-traces")]
        $context.observe($graph, $site, $node, $iteration);
        $context.entry()
    }};
}
pub(super) use score_entry;

macro_rules! score_interval {
    ($context:expr, $graph:expr, $site:expr, $node:expr, $iteration:expr) => {{
        if $iteration % 64 == 0 {
            $crate::internal::scoring_context::score_poll!(
                $context,
                $graph,
                $site,
                $node,
                Some($iteration)
            )
        } else {
            Ok(())
        }
    }};
}
pub(super) use score_interval;

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    struct LocalContext {
        polls: Cell<usize>,
        canceled: Cell<bool>,
    }

    impl Context for LocalContext {
        fn done(&self) -> Option<bool> {
            None
        }
        fn error(&self) -> Option<super::super::limits::ContextError> {
            self.polls.set(self.polls.get() + 1);
            self.canceled
                .get()
                .then_some(super::super::limits::ContextError::Cancelled)
        }
    }

    #[test]
    fn source_interval_checks_zero_and_each_sixty_fourth_item() {
        let context = LocalContext {
            polls: Cell::new(0),
            canceled: Cell::new(false),
        };
        let checked = ScoreContext::new(&context);
        let _graph = super::super::ArenaGraph::from_input(&crate::Graph::default());
        for index in 0..130 {
            score_interval!(checked, &_graph, "interval-test", None, index).unwrap();
        }
        assert_eq!(context.polls.get(), 3);
        context.canceled.set(true);
        assert_eq!(
            score_interval!(checked, &_graph, "interval-test", None, 131),
            Ok(())
        );
        assert_eq!(context.polls.get(), 3);
        assert_eq!(
            score_interval!(checked, &_graph, "interval-test", None, 192)
                .unwrap_err()
                .to_string(),
            "EdgeLength: context canceled"
        );
        assert_eq!(context.polls.get(), 4);
    }

    #[test]
    fn nil_done_is_polled_and_local_context_is_not_shared() {
        let context = LocalContext {
            polls: Cell::new(0),
            canceled: Cell::new(true),
        };
        assert!(context.shared_scoring_context().is_none());
        assert_eq!(
            ScoreContext::new(&context).check().unwrap_err().to_string(),
            "EdgeLength: context canceled"
        );
        assert_eq!(context.polls.get(), 1);
        assert_eq!(
            ScoreContext::new(&context).entry().unwrap_err().to_string(),
            "EdgeLength: context canceled"
        );
        assert_eq!(context.polls.get(), 2);
        assert_eq!(ScoreContext::none().check(), Ok(()));
        assert_eq!(ScoreContext::none().entry(), Ok(()));
    }

    #[test]
    fn done_channel_samples_every_sixty_fourth_check_and_entry_always_samples() {
        struct DoneContext {
            polls: Cell<usize>,
            canceled: Cell<bool>,
        }
        impl Context for DoneContext {
            fn done(&self) -> Option<bool> {
                Some(false)
            }
            fn error(&self) -> Option<super::super::limits::ContextError> {
                self.polls.set(self.polls.get() + 1);
                self.canceled
                    .get()
                    .then_some(super::super::limits::ContextError::Cancelled)
            }
        }
        let context = DoneContext {
            polls: Cell::new(0),
            canceled: Cell::new(false),
        };
        let checked = ScoreContext::new(&context);
        checked.entry().unwrap();
        assert_eq!(context.polls.get(), 1);
        for _ in 0..63 {
            checked.check().unwrap();
        }
        assert_eq!(context.polls.get(), 1);
        checked.check().unwrap();
        assert_eq!(context.polls.get(), 2);

        let replay = Cell::new(0);
        checked.counted(&replay).check().unwrap();
        assert_eq!(replay.get(), 1, "a skipped sample still counts for replay");
        assert_eq!(context.polls.get(), 2);

        checked.entry().unwrap();
        assert_eq!(context.polls.get(), 3);
        context.canceled.set(true);
        for _ in 0..63 {
            checked
                .check()
                .expect("a canceled Done channel is not observed inside the window");
        }
        assert_eq!(
            checked.check().unwrap_err().to_string(),
            "EdgeLength: context canceled"
        );

        context.canceled.set(false);
        checked.entry().unwrap();
        let mut owner = super::super::ArenaGraph::from_input(&crate::Graph::default());
        let before = context.polls.get();
        for _ in 0..63 {
            checked.check_with_owner(&mut owner).unwrap();
        }
        assert_eq!(context.polls.get(), before);
        checked.check_with_owner(&mut owner).unwrap();
        assert_eq!(context.polls.get(), before + 1);
        let after_owner = context.polls.get();
        checked.entry_with_owner(&mut owner).unwrap();
        assert_eq!(context.polls.get(), after_owner + 1);
        for _ in 0..63 {
            checked.check().unwrap();
        }
        assert_eq!(context.polls.get(), after_owner + 1);
    }
}
