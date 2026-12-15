//! Centralized 8-language copy for 2D/3D statistics charts and motion controls.
//!
//! Backed entirely by `crate::i18n::{Msg, fmt, tr}` across all 8 supported locales
//! (`en`, `ko`, `ja`, `zh-CN`, `zh-TW`, `es`, `de`, `fr`).
use crate::i18n::{Msg, fmt, tr};
use aitm::usage::dashboard::SkylineHorizon;

// --- Shared view & motion controls ---
pub fn view_trend() -> &'static str {
    tr(Msg::UsageTableTrend)
}
pub fn view_heatmap() -> &'static str {
    tr(Msg::ChartsViewHeatmap)
}
pub fn view_skyline() -> &'static str {
    tr(Msg::ChartsViewSkyline)
}
pub fn view_activity_2d() -> &'static str {
    tr(Msg::ChartsViewActivity2d)
}
pub fn view_table() -> &'static str {
    tr(Msg::ChartsViewTable)
}
pub fn view_cluster_3d() -> &'static str {
    tr(Msg::ChartsViewCluster3d)
}

// --- Metrics ---
pub fn metric_tokens() -> &'static str {
    tr(Msg::UsageTableTokens)
}
pub fn metric_cost() -> &'static str {
    tr(Msg::CommonCostUsd)
}
pub fn metric_messages() -> &'static str {
    tr(Msg::DetailStepsMessages)
}
pub fn metric_sessions() -> &'static str {
    tr(Msg::ChartsMetricActiveSessions)
}
pub fn metric_context_pct() -> &'static str {
    tr(Msg::ChartsMetricContextPct)
}
pub fn metric_tool_calls() -> &'static str {
    tr(Msg::ChartsMetricToolCalls)
}
pub fn metric_failed_calls() -> &'static str {
    tr(Msg::ChartsMetricFailedCalls)
}
pub fn metric_turns() -> &'static str {
    tr(Msg::ChartsMetricObservedTurns)
}

// --- Chart 1-2: 7x24 Heatmap ---
pub fn heatmap_title() -> &'static str {
    tr(Msg::ChartsHeatmapTitle)
}
pub fn heatmap_subtitle() -> &'static str {
    tr(Msg::ChartsHeatmapSubtitle)
}
pub fn weekday_name(weekday: u8) -> &'static str {
    match weekday {
        0 => tr(Msg::ChartsWeekdayMon),
        1 => tr(Msg::ChartsWeekdayTue),
        2 => tr(Msg::ChartsWeekdayWed),
        3 => tr(Msg::ChartsWeekdayThu),
        4 => tr(Msg::ChartsWeekdayFri),
        5 => tr(Msg::ChartsWeekdaySat),
        6 => tr(Msg::ChartsWeekdaySun),
        _ => "?",
    }
}
pub fn cell_no_records() -> &'static str {
    tr(Msg::UsageTrendNoRecords)
}
pub fn cell_out_of_period() -> &'static str {
    tr(Msg::ChartsHeatmapOutsidePeriod)
}
pub fn cell_dst_skipped() -> &'static str {
    tr(Msg::ChartsHeatmapDstSkipped)
}
pub fn cell_dst_repeated() -> &'static str {
    tr(Msg::ChartsHeatmapDstRepeated)
}
pub fn cell_metric_unavailable() -> &'static str {
    tr(Msg::ChartsHeatmapMetricUnavailable)
}
pub fn legend_observed_zero() -> &'static str {
    tr(Msg::UsageTrendObservedZero)
}
pub fn legend_no_records() -> &'static str {
    tr(Msg::ChartsHeatmapLegendNoRecords)
}
pub fn legend_unavailable() -> &'static str {
    tr(Msg::ChartsHeatmapLegendUnavailable)
}
pub fn legend_sqrt_scale() -> &'static str {
    tr(Msg::ChartsHeatmapLegendSqrt)
}
pub fn click_to_drilldown() -> &'static str {
    tr(Msg::ChartsHeatmapClickDrilldown)
}
pub fn excluded_undated_label() -> &'static str {
    tr(Msg::ChartsHeatmapExcludedUndated)
}
pub fn excluded_aggregate_label() -> &'static str {
    tr(Msg::ChartsHeatmapExcludedAggregate)
}
pub fn occurrences_unit() -> &'static str {
    tr(Msg::ChartsHeatmapOccurrencesUnit)
}
pub fn peak_slot_label() -> &'static str {
    tr(Msg::ChartsHeatmapPeakSlot)
}
pub fn active_cells_label() -> &'static str {
    tr(Msg::ChartsHeatmapActiveSlots)
}

// --- Chart 2-1: 3D Usage Skyline ---
pub fn skyline_title() -> &'static str {
    tr(Msg::ChartsSkylineTitle)
}
pub fn skyline_hint() -> &'static str {
    tr(Msg::ChartsSkylineHint)
}
pub fn skyline_horizon(h: SkylineHorizon) -> &'static str {
    match h {
        SkylineHorizon::Days14 => tr(Msg::ChartsSkylineHorizon14d),
        SkylineHorizon::Days30 => tr(Msg::UsageToolbarD30),
        SkylineHorizon::Days60 => tr(Msg::ChartsSkylineHorizon60d),
        SkylineHorizon::Days90 => tr(Msg::ChartsSkylineHorizon90d),
    }
}
pub fn projection_iso() -> &'static str {
    tr(Msg::ChartsCamIso)
}
pub fn projection_persp() -> &'static str {
    tr(Msg::ChartsCamPersp)
}
pub fn cam_iso() -> &'static str {
    tr(Msg::ChartsCamPresetIso)
}
pub fn cam_top() -> &'static str {
    tr(Msg::ChartsCamPresetTop)
}
pub fn cam_front() -> &'static str {
    tr(Msg::ChartsCamPresetFront)
}
pub fn cam_side() -> &'static str {
    tr(Msg::ChartsCamPresetSide)
}
pub fn cam_reset() -> &'static str {
    tr(Msg::CommonReset)
}
pub fn skyline_date_axis() -> &'static str {
    tr(Msg::ChartsSkylineDateAxis)
}
pub fn skyline_hour_axis() -> &'static str {
    tr(Msg::ChartsSkylineHourAxis)
}
pub fn skyline_color_note() -> &'static str {
    tr(Msg::ChartsSkylineColorNote)
}
pub fn skyline_truncated(shown: u16, total: i64) -> String {
    let shown_s = shown.to_string();
    let total_s = total.to_string();
    fmt(
        Msg::ChartsSkylineTruncated,
        &[("shown", &shown_s), ("total", &total_s)],
    )
}
pub fn skyline_empty() -> &'static str {
    tr(Msg::ChartsSkylineEmpty)
}

// --- Chart 1-3: Subscription Quota 2D Trajectory ---
pub fn trajectory_title() -> &'static str {
    tr(Msg::ChartsTrajectoryTitle)
}
pub fn trajectory_even_pace() -> &'static str {
    tr(Msg::ChartsTrajectoryEvenPace)
}
pub fn trajectory_now() -> &'static str {
    tr(Msg::ChartsTrajectoryNow)
}
pub fn trajectory_verified_rpc() -> &'static str {
    tr(Msg::ChartsTrajectoryVerifiedRpc)
}
pub fn trajectory_codex_rollout() -> &'static str {
    tr(Msg::ChartsTrajectoryCodexRollout)
}
pub fn trajectory_stale_point() -> &'static str {
    tr(Msg::ChartsTrajectoryStalePoint)
}
pub fn trajectory_cold_start_one() -> &'static str {
    tr(Msg::ChartsTrajectoryColdStartOne)
}
pub fn trajectory_empty() -> &'static str {
    tr(Msg::ChartsTrajectoryEmpty)
}
pub fn trajectory_bounds_unavailable() -> &'static str {
    tr(Msg::ChartsTrajectoryBoundsUnavailable)
}
pub fn trajectory_too_early() -> &'static str {
    tr(Msg::ChartsTrajectoryTooEarly)
}
pub fn trajectory_flat_burn() -> &'static str {
    tr(Msg::ChartsTrajectoryFlatBurn)
}
pub fn trajectory_projected_reset(pct: f64) -> String {
    let pct_s = format!("{:.0}", pct.clamp(0.0, 100.0));
    fmt(Msg::ChartsTrajectoryProjectedReset, &[("pct", &pct_s)])
}
pub fn trajectory_est_exhaust(time: &str, remaining: &str) -> String {
    fmt(
        Msg::ChartsTrajectoryEstExhaust,
        &[("time", time), ("remaining", remaining)],
    )
}
pub fn trajectory_samples_breakdown(total: usize, rpc: usize, rollout: usize) -> String {
    let total_s = total.to_string();
    let rpc_s = rpc.to_string();
    let rollout_s = rollout.to_string();
    fmt(
        Msg::ChartsTrajectorySamplesBreakdown,
        &[
            ("total", &total_s),
            ("rpc", &rpc_s),
            ("rollout", &rollout_s),
        ],
    )
}
pub fn countdown_short(delta_sec: i64) -> String {
    let mins = (delta_sec.max(0) + 59) / 60;
    if mins >= 1440 {
        let d_s = (mins / 1440).to_string();
        let h_s = ((mins % 1440) / 60).to_string();
        fmt(Msg::UsageSubCountdownDh, &[("d", &d_s), ("h", &h_s)])
    } else if mins >= 60 {
        let h_s = (mins / 60).to_string();
        let m_s = (mins % 60).to_string();
        fmt(Msg::UsageSubCountdownHm, &[("h", &h_s), ("m", &m_s)])
    } else {
        let m_s = mins.to_string();
        fmt(Msg::UsageSubCountdownM, &[("m", &m_s)])
    }
}
pub fn trajectory_bg_refresh_on() -> &'static str {
    tr(Msg::ChartsTrajectoryBgRefreshOn)
}
pub fn trajectory_bg_refresh_off() -> &'static str {
    tr(Msg::ChartsTrajectoryBgRefreshOff)
}
pub fn trajectory_local_overlay() -> &'static str {
    tr(Msg::ChartsTrajectoryLocalOverlay)
}
pub fn trajectory_local_disclaimer() -> &'static str {
    tr(Msg::ChartsTrajectoryLocalDisclaimer)
}
pub fn trajectory_elapsed_label() -> &'static str {
    tr(Msg::ChartsTrajectoryElapsed)
}
pub fn trajectory_used_label() -> &'static str {
    tr(Msg::ChartsTrajectoryUsed)
}
pub fn trajectory_samples_label() -> &'static str {
    tr(Msg::ChartsTrajectorySamples)
}

// --- Chart 2-2: Session 3D Cluster Scatter ---
pub fn scatter_title() -> &'static str {
    tr(Msg::ChartsScatterTitle)
}
pub fn scatter_hint() -> &'static str {
    tr(Msg::ChartsScatterHint)
}
pub fn preset_ctx_tools_tokens() -> &'static str {
    tr(Msg::ChartsScatterPresetCtxToolsTokens)
}
pub fn preset_ctx_tools_cost() -> &'static str {
    tr(Msg::ChartsScatterPresetCtxToolsCost)
}
pub fn preset_tokens_tools_cost() -> &'static str {
    tr(Msg::ChartsScatterPresetTokensToolsCost)
}
pub fn preset_ctx_tools_fail() -> &'static str {
    tr(Msg::ChartsScatterPresetCtxToolsFail)
}
pub fn scale_log() -> &'static str {
    tr(Msg::ChartsScatterScaleLog)
}
pub fn scale_linear() -> &'static str {
    tr(Msg::ChartsScatterScaleLinear)
}
pub fn color_by_provider() -> &'static str {
    tr(Msg::UsageToolbarProvider)
}
pub fn color_by_status() -> &'static str {
    tr(Msg::ChartsScatterColorStatus)
}
pub fn scatter_plotted_prefix() -> &'static str {
    tr(Msg::ChartsScatterPlotted)
}
pub fn scatter_excluded_missing() -> &'static str {
    tr(Msg::ChartsScatterExcludedMissing)
}
pub fn scatter_empty() -> &'static str {
    tr(Msg::ChartsScatterEmpty)
}
pub fn scatter_running_badge() -> &'static str {
    tr(Msg::CommonRunning)
}
pub fn scatter_cost_partial() -> &'static str {
    tr(Msg::UsageChartsPartial)
}
pub fn scatter_click_detail() -> &'static str {
    tr(Msg::ChartsScatterClickDetail)
}
pub fn scatter_overflow_note() -> &'static str {
    tr(Msg::ChartsScatterOverflowNote)
}
