// SPDX-License-Identifier: MPL-2.0
//! Process-wide kernel entries enabled by `D2RS_TALA_COUNTS=<fresh JSON path>`.
//! This module and every caller compile out without `diagnostic-traces`.
//!
//! Legacy diagnostic observers also execute work (including copies/refits).
//! Ordinary-work comparisons must disable those observers in a controlled build.
//! Counts accumulate across layout calls and seed threads; layout return
//! flushes after worker joins. They never reset behind another active layout.
//! Rust has no unified Transaction.Commit entry; that slot is reported as
//! null until its distributed boundaries have been aligned with Go.
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

static OUTPUT: OnceLock<Option<std::path::PathBuf>> = OnceLock::new();
static WRITE: Mutex<()> = Mutex::new(());
fn output() -> Option<&'static std::path::PathBuf> {
    OUTPUT
        .get_or_init(|| std::env::var_os("D2RS_TALA_COUNTS").map(Into::into))
        .as_ref()
}

#[derive(Clone, Copy)]
#[repr(usize)]
pub(crate) enum Counter {
    SizedOptimize,
    SizelessOptimize,
    SizedMove,
    SizedCandidateScore,
    NodeScore,
    NodeScorePrepare,
    GlobalScore,
    GlobalScoreAlignment,
    GlobalScoreEquidistanceBase,
    GlobalScoreEquidistanceTrial,
    GlobalScoreGapNormalization,
    GlobalScoreSwapBase,
    GlobalScoreSwapTrial,
    GlobalSessionBuild,
    GlobalSessionBaseReuse,
    GlobalSessionCacheHit,
    GlobalSessionTrial,
    GlobalSessionVerified,
    SwapTrial,
    TransposeTrial,
    AlignmentAttempt,
    GapPass,
    GapReduce,
    GapInnerTrial,
    RefitContainers,
    TransactionCommit,
    TransactionValidate,
    Binpack,
    BinpackTrial,
    RouteSearch,
    VisibilityBuild,
    QueuePop,
    GraphClone,
    GeometrySnapshot,
    GeometrySnapshotUnchecked,
    PlacementCostSnapshot,
    Layout,
    StagePrescale,
    StagePreprocessSequences,
    StagePreprocess,
    StagePreprocessTrees,
    StagePreprocessHierarchies,
    StagePreprocessClusters,
    StagePreprocessHubs,
    StageNodePlacement,
    StageSwapStuff,
    StageTranspose,
    StageAlignAxes,
    StageGapNormalization,
    StageOptimizeClusters,
    StageBalanceSymmetry,
    StageEquidistance,
    StageBinPack,
    StageCleanupStuff,
    StageRescale,
    StageEdgeRouting,
    StageCrosshatch,
    StageDejitter,
    StageSimplifyEdgeRoutes,
    StageSwapEdgePorts,
    StageStraightEdgesFallback,
    StageBalanceEdgeSegments,
    StageFixClusterEdgeBranching,
    StageTraceEdgesToShapeBorder,
    StageReorderDuplicates,
    StagePlaceLabels,
    StageNudgeEdgeChannels,
    StageShortcutEdgeRoutes,
    StageNormalize,
    AggregateProjectionReconcile,
    AggregateProjectionReconcileHit,
    SymmetryMemoHit,
    SymmetryMemoMiss,
    ScoringBelowWorkerCutoff,
    ScoringWorkerCutoffVerified,
    QueuePush,
    RouteExpand,
    VisibilityHierarchyBuild,
    EdgeTermVisited,
    EdgeTermDone,
    ExitEdgeBase,
    ExitEdgeTotal,
    ObstructionSetBuild,
    ObstructionCandidate,
    NodeSymmetry,
    ColumnCrossingCost,
    SizedMovePosition,
    SizedMovePositionAdmitted,
    SizedMoveCountedDescendantPosition,
    SizedMoveWorkBatch,
    SizedMoveWorkBatchVerified,
    SizedBestSwap,
    SizedSwapCandidate,
    SizedSwapTrial,
    SizedSwapScoreFirst,
    SizedSwapScoreSecond,
    QuietStamp,
    WorkspacePositions,
    MemoLookup,
    MemoHit,
    MemoStore,
    MemoUsable,
    SizelessMove,
    SizelessMovePosition,
    SizelessBestSwap,
    SizelessSwapCandidate,
    CompactionMove,
    CompactionMovePosition,
    CompactionScoreReuse,
    NodesEdgeLength,
    SwapOptimize,
    GlobalSwapCandidate,
    GlobalSwapLocalScore,
    GlobalSwapScore,
    SwapCrossingRecount,
    SwapCrossingReuse,
    SwapCrossingChangedEdge,
    SwapCrossingFullFallback,
    GlobalSwapRollback,
    ContainerWrap,
    GeometryFingerprint,
    ObstructionSweepBuildVisit,
    ObstructionSweepVerified,
    OrdinaryRefitVisit,
    ProjectedRefitVisit,
    SizelessCompactionVerified,
    ObstructionSweepBufferReuse,
    ObstructionSweepBufferGrowth,
    #[cfg(not(target_arch = "wasm32"))]
    SwapBaseScoreReuse,
    #[cfg(not(target_arch = "wasm32"))]
    SwapBaseScoreVerified,
    #[cfg(not(target_arch = "wasm32"))]
    TransposeWrapReuse,
    #[cfg(not(target_arch = "wasm32"))]
    TransposeWrapVerified,
}
const NAMES: &[&str] = &[
    "sized_optimize",
    "sizeless_optimize",
    "sized_move",
    "sized_candidate_score",
    "node_score",
    "node_score_prepare",
    "global_score",
    "global_score_alignment",
    "global_score_equidistance_base",
    "global_score_equidistance_trial",
    "global_score_gap_normalization",
    "global_score_swap_base",
    "global_score_swap_trial",
    "global_session_build",
    "global_session_base_reuse",
    "global_session_cache_hit",
    "global_session_trial",
    "global_session_verified",
    "swap_trial",
    "transpose_trial",
    "alignment_attempt",
    "gap_pass",
    "gap_reduce",
    "gap_inner_trial",
    "refit_containers",
    "transaction_commit",
    "transaction_validate",
    "binpack",
    "binpack_trial",
    "route_search",
    "visibility_build",
    "queue_pop",
    "graph_clone",
    "geometry_snapshot",
    "geometry_snapshot_unchecked",
    "placement_cost_snapshot",
    "layout",
    "stage.Prescale",
    "stage.PreprocessSequences",
    "stage.Preprocess",
    "stage.PreprocessTrees",
    "stage.PreprocessHierarchies",
    "stage.PreprocessClusters",
    "stage.PreprocessHubs",
    "stage.NodePlacement",
    "stage.SwapStuff",
    "stage.Transpose",
    "stage.AlignAxes",
    "stage.GapNormalization",
    "stage.OptimizeClusters",
    "stage.BalanceSymmetry",
    "stage.Equidistance",
    "stage.BinPack",
    "stage.CleanupStuff",
    "stage.Rescale",
    "stage.EdgeRouting",
    "stage.Crosshatch",
    "stage.Dejitter",
    "stage.SimplifyEdgeRoutes",
    "stage.SwapEdgePorts",
    "stage.StraightEdgesFallback",
    "stage.BalanceEdgeSegments",
    "stage.FixClusterEdgeBranching",
    "stage.TraceEdgesToShapeBorder",
    "stage.ReorderDuplicates",
    "stage.PlaceLabels",
    "stage.NudgeEdgeChannels",
    "stage.ShortcutEdgeRoutes",
    "stage.Normalize",
    "aggregate_projection_reconcile",
    "aggregate_projection_reconcile_hit",
    "symmetry_memo_hit",
    "symmetry_memo_miss",
    "scoring_below_worker_cutoff",
    "scoring_worker_cutoff_verified",
    "queue_push",
    "route_expand",
    "visibility_hierarchy_build",
    "edge_term_visited",
    "edge_term_done",
    "exit_edge_base",
    "exit_edge_total",
    "obstruction_set_build",
    "obstruction_candidate",
    "node_symmetry",
    "column_crossing_cost",
    "sized_move_position",
    "sized_move_position_admitted",
    "sized_move_counted_descendant_position",
    "sized_move_work_batch",
    "sized_move_work_batch_verified",
    "sized_best_swap",
    "sized_swap_candidate",
    "sized_swap_trial",
    "sized_swap_score_first",
    "sized_swap_score_second",
    "quiet_stamp",
    "workspace_positions",
    "memo_lookup",
    "memo_hit",
    "memo_store",
    "memo_usable",
    "sizeless_move",
    "sizeless_move_position",
    "sizeless_best_swap",
    "sizeless_swap_candidate",
    "compaction_move",
    "compaction_move_position",
    "compaction_score_reuse",
    "nodes_edge_length",
    "swap_optimize",
    "global_swap_candidate",
    "global_swap_local_score",
    "global_swap_score",
    "swap_crossing_recount",
    "swap_crossing_reuse",
    "swap_crossing_changed_edge",
    "swap_crossing_full_fallback",
    "global_swap_rollback",
    "container_wrap",
    "geometry_fingerprint",
    "obstruction_sweep_build_visit",
    "obstruction_sweep_verified",
    "ordinary_refit_visit",
    "projected_refit_visit",
    "sizeless_compaction_verified",
    "obstruction_sweep_buffer_reuse",
    "obstruction_sweep_buffer_growth",
    #[cfg(not(target_arch = "wasm32"))]
    "swap_base_score_reuse",
    #[cfg(not(target_arch = "wasm32"))]
    "swap_base_score_verified",
    #[cfg(not(target_arch = "wasm32"))]
    "transpose_wrap_reuse",
    #[cfg(not(target_arch = "wasm32"))]
    "transpose_wrap_verified",
];
static COUNTS: [AtomicU64; NAMES.len()] = [const { AtomicU64::new(0) }; NAMES.len()];

#[inline]
pub(crate) fn hit(counter: Counter) {
    if output().is_some() {
        COUNTS[counter as usize].fetch_add(1, Ordering::Relaxed);
    }
}
macro_rules! count {
    ($counter:ident) => {
        $crate::internal::call_counts::hit($crate::internal::call_counts::Counter::$counter)
    };
}
pub(crate) use count;

pub(crate) struct Dump;
impl Drop for Dump {
    fn drop(&mut self) {
        if let Some(path) = output() {
            let _write = WRITE.lock().expect("call counter writer");
            let counts: std::collections::BTreeMap<_, _> = NAMES
                .iter()
                .zip(COUNTS.iter())
                .map(|(name, count)| {
                    (
                        *name,
                        if *name == "transaction_commit" {
                            None
                        } else {
                            Some(count.load(Ordering::Relaxed))
                        },
                    )
                })
                .collect();
            std::fs::write(
                path,
                serde_json::to_vec_pretty(&counts).expect("counter JSON"),
            )
            .expect("write D2RS_TALA_COUNTS");
        }
    }
}
