use crate::api::{ApiClient, ApiError, BidRecord, BidRequest, Envelope, LotInfo, Session};
use crate::money::Money;
use crate::state::{publish_snapshot, ActiveLotView, AppState};
use serde::Serialize;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tauri::AppHandle;
use tokio::sync::watch;

const POLL_NEAR_MS: u64 = 120;
const POLL_FAR_MS: u64 = 800;

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum GuardPhase {
    Idle,
    Waiting,
    Submitting,
    Success,
    Failed,
    Stopped,
}

impl GuardPhase {
    pub fn is_active(self) -> bool {
        matches!(self, GuardPhase::Waiting | GuardPhase::Submitting)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            GuardPhase::Idle => "idle",
            GuardPhase::Waiting => "waiting",
            GuardPhase::Submitting => "submitting",
            GuardPhase::Success => "success",
            GuardPhase::Failed => "failed",
            GuardPhase::Stopped => "stopped",
        }
    }
}

#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct LogLine {
    pub at_ms: i64,
    pub level: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct QueueProgress {
    pub target_seq: i64,
    pub total_lots: usize,
    pub active_seq: Option<i64>,
    pub active_title: Option<String>,
    pub active_status: Option<i64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GuardView {
    pub run_id: String,
    pub phase: GuardPhase,
    pub message: String,
    pub bid_amount_cents: Option<i64>,
    pub bid_amount: Option<String>,
    pub started_at_ms: Option<i64>,
    pub detected_at_ms: Option<i64>,
    pub submitted_at_ms: Option<i64>,
    pub accepted_at_ms: Option<i64>,
    pub detected_to_accept_ms: Option<u64>,
    pub attempts: u32,
    pub paddle: Option<String>,
    pub verified_in_history: bool,
    pub accepted_bidder: Option<String>,
    pub accepted_record_time: Option<String>,
    pub error: Option<String>,
    pub progress: Option<QueueProgress>,
    pub events: Vec<LogLine>,
}

impl Default for GuardView {
    fn default() -> Self {
        Self {
            run_id: String::new(),
            phase: GuardPhase::Idle,
            message: "尚未启用值守".into(),
            bid_amount_cents: None,
            bid_amount: None,
            started_at_ms: None,
            detected_at_ms: None,
            submitted_at_ms: None,
            accepted_at_ms: None,
            detected_to_accept_ms: None,
            attempts: 0,
            paddle: None,
            verified_in_history: false,
            accepted_bidder: None,
            accepted_record_time: None,
            error: None,
            progress: None,
            events: Vec::new(),
        }
    }
}

pub struct RunContext {
    pub run_id: String,
    pub lot: LotInfo,
    pub bid: Money,
    pub session: Session,
    pub paddle: String,
    pub total_lots: usize,
    pub target_seq: i64,
}

pub fn log_line(view: &mut GuardView, level: &str, message: impl Into<String>) -> LogLine {
    let line = LogLine {
        at_ms: chrono::Utc::now().timestamp_millis(),
        level: level.to_string(),
        message: message.into(),
    };
    view.events.push(line.clone());
    if view.events.len() > 240 {
        let drop_n = view.events.len() - 240;
        view.events.drain(0..drop_n);
    }
    line
}

fn append_log(state: &AppState, view: &mut GuardView, level: &str, message: impl Into<String>) {
    let line = log_line(view, level, message);
    state.persist_log(&view.run_id, &line);
}

fn emit(app: &AppHandle, state: &Arc<AppState>) {
    publish_snapshot(app, state);
}

fn is_terminal(status: i64) -> bool {
    matches!(status, 4 | 5 | 6 | 7 | 8)
}

fn status_label(status: i64) -> &'static str {
    match status {
        1 => "未开始",
        2 => "自由竞价",
        3 => "限时竞价",
        4 => "已流拍",
        5 => "已成交",
        6 => "核实中",
        7 => "等待拍卖师处理",
        8 => "已撤拍",
        _ => "状态未知",
    }
}

/// The background state machine. It only ever submits for the single lot in
/// `ctx`, and only after that lot's own server status becomes open (2 or 3).
pub async fn run_guard(
    state: Arc<AppState>,
    app: AppHandle,
    ctx: RunContext,
    mut cancel: watch::Receiver<bool>,
) {
    let RunContext { run_id, lot, bid, session, paddle, total_lots, target_seq } = ctx;
    let client: ApiClient = state.client.clone();
    let mut near = false;
    let mut failures = 0u32;
    let mut last_progress: Option<QueueProgress> = None;

    {
        let mut rt = state.runtime.lock().unwrap();
        let v = &mut rt.view;
        v.phase = GuardPhase::Waiting;
        v.message = "值守中：等待平台把目标标的改为可出价".into();
        v.started_at_ms = Some(chrono::Utc::now().timestamp_millis());
        v.detected_at_ms = None;
        v.submitted_at_ms = None;
        v.accepted_at_ms = None;
        v.detected_to_accept_ms = None;
        v.attempts = 0;
        v.verified_in_history = false;
        v.accepted_bidder = None;
        v.accepted_record_time = None;
        v.error = None;
        v.events.clear();
        append_log(
            &state,
            v,
            "info",
            format!("值守已启用 · 实盘模式（平台接受一次即停） · 唯一目标 {} {} · 预设出价 {} 元", lot.seq, lot.title, bid.plain()),
        );
        append_log(&state, v, "info", "只认平台状态：目标变为自由竞价/限时竞价才触发；不按预测时间提前出价。");
    }
    emit(&app, &state);

    loop {
        if *cancel.borrow() {
            finish_stopped(&state, &app, &run_id);
            return;
        }

        let poll_started = Instant::now();
        let result = client.lot_list(lot.pmh_id).await;
        match result {
            Ok(list) => {
                failures = 0;
                let target = list.iter().find(|l| l.id == lot.id).cloned();
                let active = list.iter().find(|l| matches!(l.status, 2 | 3)).cloned();
                let progress = QueueProgress {
                    target_seq,
                    total_lots,
                    active_seq: active.as_ref().map(|l| l.seq),
                    active_title: active.as_ref().map(|l| l.title.clone()),
                    active_status: active.as_ref().map(|l| l.status),
                };

                let progress_changed = match (&last_progress, &progress) {
                    (Some(a), b) => a.active_seq != b.active_seq || a.active_title != b.active_title || a.active_status != b.active_status,
                    _ => true,
                };
                if progress_changed {
                    last_progress = Some(progress.clone());
                    let mut rt = state.runtime.lock().unwrap();
                    if rt.view.run_id == run_id {
                        rt.view.progress = Some(progress);
                    }
                    drop(rt);
                    emit(&app, &state);
                }

                match target {
                    None => {
                        failures += 1;
                        if failures == 1 || failures % 20 == 0 {
                            with_warning(&state, &app, &run_id, format!("本场标的列表暂时没有目标 {}，稍后自动重试。", lot.id));
                        }
                    }
                    Some(target) => {
                    if matches!(target.status, 2 | 3) {
                        // Start the stopwatch at the instant the poll observes
                        // the open state. Everything before the POST below is
                        // kept to a couple of in-memory updates.
                        let detected = Instant::now();
                        let started_now = {
                            let mut rt = state.runtime.lock().unwrap();
                            if rt.view.run_id != run_id || rt.view.phase != GuardPhase::Waiting {
                                false
                            } else {
                                rt.view.phase = GuardPhase::Submitting;
                                rt.view.detected_at_ms = Some(chrono::Utc::now().timestamp_millis());
                                rt.view.message = "发现目标已开放，正在提交…".into();
                                true
                            }
                        };
                        if !started_now {
                            return;
                        }
                        // Keep the left-hand target sheet in sync with the
                        // authoritative state that just made us submit.
                        if let Some(preview) = state.preview.lock().unwrap().as_mut() {
                            if preview.id == lot.id {
                                preview.status = target.status;
                                preview.status_name = status_label(target.status).into();
                                preview.active_lot = Some(ActiveLotView {
                                    id: target.id,
                                    seq: target.seq,
                                    title: target.title.clone(),
                                    status: target.status,
                                });
                            }
                        }
                        // Refresh the UI on a side task; do not wait for a
                        // snapshot or disk write before sending the bid.
                        {
                            let ui_app = app.clone();
                            let ui_state = state.clone();
                            let _ = tokio::spawn(async move { publish_snapshot(&ui_app, &ui_state); });
                        }
                        execute_bid(&state, &app, &run_id, &client, &session, &lot, &paddle, bid, detected).await;
                        return;
                    }

                    if is_terminal(target.status) {
                        finish_failed(
                            &state,
                            &app,
                            &run_id,
                            format!("尚未提交，目标已变为「{}」，本次值守结束。", status_label(target.status)),
                        );
                        return;
                    }
                    }
                }

                // "Near" means every earlier lot is no longer waiting/active.
                // Staff open the next lot only after the previous one closes;
                // this is the only period where we poll more frequently.
                near = list.iter().filter(|l| l.seq < target_seq).all(|l| !matches!(l.status, 1 | 2 | 3));
            }
            Err(err) => {
                failures += 1;
                if failures == 1 || failures % 25 == 0 {
                    with_warning(&state, &app, &run_id, format!("状态查询失败，将自动重试：{}", err.message));
                }
            }
        }

        // Keep a steady cadence even when a status response takes time; the
        // previous version slept the full interval *after* each response.
        let interval = Duration::from_millis(if near { POLL_NEAR_MS } else { POLL_FAR_MS });
        let delay = interval.saturating_sub(poll_started.elapsed());
        tokio::select! {
            _ = tokio::time::sleep(delay) => {}
            changed = cancel.changed() => {
                if changed.is_ok() && *cancel.borrow() {
                    finish_stopped(&state, &app, &run_id);
                    return;
                }
            }
        }
    }
}

fn with_warning(state: &Arc<AppState>, app: &AppHandle, run_id: &str, message: String) {
    let changed = {
        let mut rt = state.runtime.lock().unwrap();
        if rt.view.run_id == run_id && rt.view.phase == GuardPhase::Waiting {
            append_log(state, &mut rt.view, "warn", message);
            true
        } else {
            false
        }
    };
    if changed {
        emit(app, state);
    }
}

fn finish_stopped(state: &Arc<AppState>, app: &AppHandle, run_id: &str) {
    let changed = {
        let mut rt = state.runtime.lock().unwrap();
        if rt.view.run_id == run_id && rt.view.phase == GuardPhase::Waiting {
            rt.view.phase = GuardPhase::Stopped;
            rt.view.message = "已停止值守，未提交任何出价。".into();
            append_log(state, &mut rt.view, "warn", "值守已人工停止。未提交出价。");
            rt.guard.take();
            true
        } else {
            false
        }
    };
    if changed {
        emit(app, state);
    }
}

fn finish_failed(state: &Arc<AppState>, app: &AppHandle, run_id: &str, message: String) {
    let changed = {
        let mut rt = state.runtime.lock().unwrap();
        if rt.view.run_id == run_id {
            rt.view.phase = GuardPhase::Failed;
            rt.view.message = message.clone();
            rt.view.error = Some(message.clone());
            append_log(state, &mut rt.view, "error", message);
            rt.guard.take();
            true
        } else {
            false
        }
    };
    if changed {
        emit(app, state);
    }
}

fn looks_like_auth_failure(message: &str) -> bool {
    let lower = message.to_lowercase();
    ["登录", "未登陆", "apptoken", "token", "重新登", "账号"].iter().any(|key| lower.contains(key))
}

#[allow(clippy::too_many_arguments)]
async fn execute_bid(
    state: &Arc<AppState>,
    app: &AppHandle,
    run_id: &str,
    client: &ApiClient,
    session: &Session,
    lot: &LotInfo,
    paddle: &str,
    bid: Money,
    detected: Instant,
) {
    let mut baseline = lot.start_price;
    let mut attempts: u32 = 0;

    loop {
        attempts += 1;
        let Some(increment) = bid.checked_sub(baseline) else {
            finish_failed(state, app, run_id, "预设出价已不高于当前价，未再追价。".into());
            return;
        };
        {
            let mut rt = state.runtime.lock().unwrap();
            if rt.view.run_id != run_id || rt.view.phase != GuardPhase::Submitting {
                return;
            }
            rt.view.attempts = attempts;
            rt.view.submitted_at_ms = Some(chrono::Utc::now().timestamp_millis());
        }

        let req = BidRequest { bd_id: lot.id, paddle: paddle.to_string(), increment, new_price: bid };
        let response: Result<Envelope, ApiError> = client.place_bid(session, &req).await;
        let accepted_at = chrono::Utc::now().timestamp_millis();
        let elapsed_ms = detected.elapsed().as_millis() as u64;

        // Logging and UI notification happen after the request is on the
        // wire. This keeps the detection -> POST path free of disk I/O and
        // snapshot serialization.
        {
            let mut rt = state.runtime.lock().unwrap();
            if rt.view.run_id == run_id {
                append_log(
                    state,
                    &mut rt.view,
                    "info",
                    format!("检测到目标可出价，向平台发起第 {attempts} 次请求：出价 {} 元（较当前基准 +{} 元）。", bid.plain(), increment.plain()),
                );
            }
        }

        match response {
            Ok(env) if env.code == 1 => {
                finish_success(state, app, run_id, client, session, lot, bid, env.msg, accepted_at, elapsed_ms).await;
                return;
            }
            Ok(env) => {
                let msg = if env.msg.trim().is_empty() { "平台未接受本次出价".to_string() } else { env.msg.trim().to_string() };
                with_reject_log(state, app, run_id, format!("平台未接受第 {attempts} 次请求：{msg}"));

                if looks_like_auth_failure(&msg) {
                    finish_failed(state, app, run_id, format!("提交未成功：{msg}。登录状态可能已失效，请重新登录后再试。"));
                    return;
                }

                // A rejection is not an accepted bid. Re-read the official
                // record before deciding anything; never raise the price.
                match client.find_accepted_bid(session, lot.id, bid).await {
                    Ok(Some(record)) => {
                        finish_success_with_record(state, app, run_id, bid, msg, accepted_at, elapsed_ms, Some(record), "平台响应未明确，但出价记录已经出现本账号的这一笔。".into());
                        return;
                    }
                    Ok(None) => {}
                    Err(_) => {}
                }

                if attempts >= 2 {
                    finish_failed(state, app, run_id, format!("平台未接受出价：{msg}。已达到本固定报价的尝试上限，未追价。"));
                    return;
                }

                let latest = match client.bid_list(lot.id).await {
                    Ok(records) => records,
                    Err(err) => {
                        finish_failed(state, app, run_id, format!("平台拒绝出价（{msg}），且无法刷新当前价：{}。未追价。", err.message));
                        return;
                    }
                };
                let highest = latest.first().and_then(|r| Money::parse(&r.dangqianjia).ok());
                let Some(highest) = highest else {
                    if latest.is_empty() && attempts < 2 {
                        baseline = lot.start_price;
                        with_warning(
                            state,
                            app,
                            run_id,
                            "平台暂未接受请求，且出价记录仍为空；按原固定金额再尝试一次，不提高出价。".into(),
                        );
                        continue;
                    }
                    finish_failed(state, app, run_id, format!("平台未接受出价：{msg}。无法确定当前最高价，未追价。"));
                    return;
                };
                if highest.cents() >= bid.cents() {
                    finish_failed(
                        state,
                        app,
                        run_id,
                        format!("别人的出价已到 {} 元，你的固定出价 {} 元不能再提交。未追价。", highest.plain(), bid.plain()),
                    );
                    return;
                }
                let Some(new_increment) = bid.checked_sub(highest) else {
                    finish_failed(state, app, run_id, "无法计算当前加价差额，未追价。".into());
                    return;
                };
                if lot.increment.cents() <= 0 || new_increment.cents() % lot.increment.cents() != 0 {
                    finish_failed(
                        state,
                        app,
                        run_id,
                        format!("当前最高价已是 {} 元，固定出价 {} 元不符合此次加价幅度，未追价。", highest.plain(), bid.plain()),
                    );
                    return;
                }
                baseline = highest;
                let changed = {
                    let mut rt = state.runtime.lock().unwrap();
                    if rt.view.run_id == run_id {
                        append_log(
                            state,
                            &mut rt.view,
                            "warn",
                            format!("当前最高价已刷新为 {} 元。仍按同一固定金额 {} 元重算差额；不提高出价。", highest.plain(), bid.plain()),
                        );
                        true
                    } else {
                        false
                    }
                };
                if changed {
                    emit(app, state);
                }
            }
            Err(err) => {
                let error_message = err.message.clone();
                with_reject_log(state, app, run_id, format!("提交请求异常：{error_message}"));
                // The request may have reached the server even if the reply
                // was lost. Check the record before drawing a conclusion.
                tokio::time::sleep(Duration::from_millis(180)).await;
                match client.find_accepted_bid(session, lot.id, bid).await {
                    Ok(Some(record)) => {
                        finish_success_with_record(state, app, run_id, bid, "平台已接受出价".into(), accepted_at, elapsed_ms, Some(record), format!("提交响应异常（{error_message}），但出价记录已出现本账号的这一笔。"));
                    }
                    Ok(None) => {
                        finish_failed(state, app, run_id, format!("提交结果未确认：{error_message}。未查询到已接受记录，为避免重复出价不再自动重发；请立即查看官网出价记录。"));
                    }
                    Err(check_err) => {
                        finish_failed(state, app, run_id, format!("提交结果未确认：{error_message}；核对记录也失败：{}。为避免重复出价不再重发，请立即查看官网出价记录。", check_err.message));
                    }
                }
                return;
            }
        }
    }
}

fn with_reject_log(state: &Arc<AppState>, app: &AppHandle, run_id: &str, message: String) {
    let changed = {
        let mut rt = state.runtime.lock().unwrap();
        if rt.view.run_id == run_id {
            append_log(state, &mut rt.view, "warn", message);
            true
        } else {
            false
        }
    };
    if changed {
        emit(app, state);
    }
}

#[allow(clippy::too_many_arguments)]
async fn finish_success(
    state: &Arc<AppState>,
    app: &AppHandle,
    run_id: &str,
    client: &ApiClient,
    session: &Session,
    lot: &LotInfo,
    bid: Money,
    msg: String,
    accepted_at: i64,
    elapsed_ms: u64,
) {
    let message = if msg.trim().is_empty() { "平台已接受出价".to_string() } else { msg.trim().to_string() };
    {
        let mut rt = state.runtime.lock().unwrap();
        if rt.view.run_id == run_id {
            rt.view.phase = GuardPhase::Success;
            rt.view.accepted_at_ms = Some(accepted_at);
            rt.view.detected_to_accept_ms = Some(elapsed_ms);
            rt.view.verified_in_history = false;
            rt.view.message = format!("平台已接受出价：{} 元。本任务已停止。", bid.plain());
            append_log(
                state,
                &mut rt.view,
                "good",
                format!("平台已接受出价（检测到响应历时 {elapsed_ms} ms）：{message}。自动值守立即停止。"),
            );
        }
    }
    emit(app, state);

    let mut record: Option<BidRecord> = None;
    for i in 0..4 {
        if i > 0 {
            tokio::time::sleep(Duration::from_millis(160)).await;
        }
        if let Ok(Some(found)) = client.find_accepted_bid(session, lot.id, bid).await {
            record = Some(found);
            break;
        }
    }

    let mut rt = state.runtime.lock().unwrap();
    if rt.view.run_id == run_id {
        if let Some(rec) = record {
            rt.view.verified_in_history = true;
            if !rec.jingpaihaopai.trim().is_empty() {
                rt.view.accepted_bidder = Some(rec.jingpaihaopai);
            }
            rt.view.accepted_record_time = Some(rec.addtime_name);
            append_log(state, &mut rt.view, "good", "已在平台公开出价记录中核实到本账号的这一笔出价。");
        } else {
            append_log(state, &mut rt.view, "warn", "平台已接受出价，但公开记录暂未显示（可能稍有延迟）。请稍后在官网核对。本程序不会再提交。");
        }
        rt.guard.take();
    }
    drop(rt);
    emit(app, state);
}

#[allow(clippy::too_many_arguments)]
fn finish_success_with_record(
    state: &Arc<AppState>,
    app: &AppHandle,
    run_id: &str,
    bid: Money,
    _msg: String,
    accepted_at: i64,
    elapsed_ms: u64,
    record: Option<BidRecord>,
    why: String,
) {
    let mut rt = state.runtime.lock().unwrap();
    if rt.view.run_id != run_id {
        return;
    }
    rt.view.phase = GuardPhase::Success;
    rt.view.accepted_at_ms = Some(accepted_at);
    rt.view.detected_to_accept_ms = Some(elapsed_ms);
    rt.view.message = format!("平台已记录出价：{} 元。本任务已停止。", bid.plain());
    let mut verified = false;
    if let Some(rec) = record {
        if Money::parse(&rec.dangqianjia).ok() == Some(bid) {
            verified = true;
            rt.view.verified_in_history = true;
            if !rec.jingpaihaopai.trim().is_empty() {
                rt.view.accepted_bidder = Some(rec.jingpaihaopai);
            }
            rt.view.accepted_record_time = Some(rec.addtime_name);
        }
    }
    append_log(state, &mut rt.view, "good", why);
    if verified {
        append_log(state, &mut rt.view, "good", "已在平台公开出价记录中核实到本账号的这一笔出价。自动值守立即停止。");
    }
    rt.guard.take();
    drop(rt);
    emit(app, state);
}
