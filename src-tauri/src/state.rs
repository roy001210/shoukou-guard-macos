use crate::api::{
    validate_first_bid, ApiClient, ApiError, BidRecord, Eligibility, LotBrief, LotInfo, Session, SessionView,
};
use crate::engine::{log_line, run_guard, GuardPhase, GuardView, LogLine, QueueProgress, RunContext};
use crate::money::Money;
use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter, State};
use tokio::sync::watch;
use tokio::task::JoinHandle;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EligibilityView {
    pub state: String,
    pub label: String,
    pub detail: String,
    pub paddle: Option<String>,
    pub is_eligible: bool,
}

impl From<&Eligibility> for EligibilityView {
    fn from(e: &Eligibility) -> Self {
        Self {
            state: e.state.to_string(),
            label: e.label.clone(),
            detail: e.detail.clone(),
            paddle: e.paddle.clone(),
            is_eligible: e.is_eligible(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ActiveLotView {
    pub id: i64,
    pub seq: i64,
    pub title: String,
    pub status: i64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TargetPreview {
    pub id: i64,
    pub pmh_id: i64,
    pub parent_id: i64,
    pub title: String,
    pub seq: i64,
    pub total_lots: usize,
    pub auction_name: String,
    pub status: i64,
    pub status_name: String,
    pub start_price_cents: i64,
    pub start_price: String,
    pub increment_cents: i64,
    pub increment: String,
    pub deposit_cents: i64,
    pub deposit: String,
    pub reserve_flag: String,
    pub scheduled_start: String,
    pub commission_note: String,
    pub highest_bid_cents: Option<i64>,
    pub highest_bid: Option<String>,
    pub active_lot: Option<ActiveLotView>,
    pub eligibility: Option<EligibilityView>,
}

impl TargetPreview {
    fn from_parts(info: &LotInfo, list: &[LotBrief], records: &[BidRecord], eligibility: Option<&Eligibility>) -> Self {
        let highest_record = records.iter()
            .filter_map(|r| Money::parse(&r.dangqianjia).ok().map(|m| (m, r.clone())))
            .max_by_key(|(m, _)| m.cents());
        let active = list.iter().find(|l| matches!(l.status, 2 | 3));
        let status_name = if info.status_name.trim().is_empty() {
            match info.status {
                1 => "未开始",
                2 => "自由竞价",
                3 => "限时竞价",
                4 => "已流拍",
                5 => "已成交",
                8 => "已撤拍",
                _ => "状态以官网为准",
            }.to_string()
        } else { info.status_name.clone() };
        Self {
            id: info.id,
            pmh_id: info.pmh_id,
            parent_id: info.parent_id,
            title: info.title.clone(),
            seq: info.seq,
            total_lots: list.len(),
            auction_name: info.auction_name.clone(),
            status: info.status,
            status_name,
            start_price_cents: info.start_price.cents(),
            start_price: info.start_price.plain(),
            increment_cents: info.increment.cents(),
            increment: info.increment.plain(),
            deposit_cents: info.deposit.cents(),
            deposit: info.deposit.plain(),
            reserve_flag: if info.reserve_flag.trim().is_empty() { "以官网为准".into() } else { info.reserve_flag.clone() },
            scheduled_start: info.scheduled_start.clone(),
            commission_note: info.commission_note.clone(),
            highest_bid_cents: highest_record.as_ref().map(|(m, _)| m.cents()),
            highest_bid: highest_record.as_ref().map(|(m, _)| m.plain()),
            active_lot: active.map(|l| ActiveLotView { id: l.id, seq: l.seq, title: l.title.clone(), status: l.status }),
            eligibility: eligibility.map(EligibilityView::from),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppSnapshot {
    pub session: Option<SessionView>,
    pub preview: Option<TargetPreview>,
    pub guard: GuardView,
    pub server_offset_ms: i64,
    pub log_dir: String,
    pub api_is_default: bool,
}

#[derive(Clone)]
pub struct SessionRecord {
    pub session: Session,
    pub view: SessionView,
}

pub struct ActiveGuard {
    pub cancel: watch::Sender<bool>,
    pub join: JoinHandle<()>,
}

pub struct Runtime {
    pub view: GuardView,
    pub guard: Option<ActiveGuard>,
}

impl Default for Runtime {
    fn default() -> Self {
        Self { view: GuardView::default(), guard: None }
    }
}

pub struct AppState {
    pub client: ApiClient,
    pub session: Mutex<Option<SessionRecord>>,
    pub preview: Mutex<Option<TargetPreview>>,
    pub runtime: Mutex<Runtime>,
    pub starting: AtomicBool,
    pub run_seq: AtomicU64,
    pub log_dir: PathBuf,
    pub api_is_default: bool,
}

impl AppState {
    pub fn new(log_dir: PathBuf) -> Result<Arc<Self>, String> {
        fs::create_dir_all(&log_dir).map_err(|e| format!("无法创建运行记录目录：{e}"))?;
        let base = ApiClient::default_base();
        let api_is_default = base.trim_end_matches('/') == crate::api::DEFAULT_API_BASE.trim_end_matches('/');
        let client = ApiClient::new(base).map_err(|e| e.message)?;
        Ok(Arc::new(Self {
            client,
            session: Mutex::new(None),
            preview: Mutex::new(None),
            runtime: Mutex::new(Runtime::default()),
            starting: AtomicBool::new(false),
            run_seq: AtomicU64::new(1),
            log_dir,
            api_is_default,
        }))
    }

    pub fn persist_log(&self, run_id: &str, line: &LogLine) {
        if run_id.is_empty() {
            return;
        }
        let file = self.log_dir.join(format!("runs-{}.jsonl", chrono::Local::now().format("%Y-%m-%d")));
        let Ok(mut f) = OpenOptions::new().create(true).append(true).open(file) else {
            return;
        };
        let value = serde_json::json!({
            "atMs": line.at_ms,
            "runId": run_id,
            "level": line.level,
            "message": line.message,
        });
        let _ = writeln!(f, "{value}");
    }
}

pub fn snapshot(state: &AppState) -> AppSnapshot {
    let session = state.session.lock().unwrap().as_ref().map(|r| r.view.clone());
    let preview = state.preview.lock().unwrap().clone();
    let guard = state.runtime.lock().unwrap().view.clone();
    AppSnapshot {
        session,
        preview,
        guard,
        server_offset_ms: state.client.server_offset_ms(),
        log_dir: state.log_dir.to_string_lossy().to_string(),
        api_is_default: state.api_is_default,
    }
}

pub fn publish_snapshot(app: &AppHandle, state: &Arc<AppState>) {
    let snap = snapshot(state);
    let _ = app.emit("snapshot-changed", snap);
}

pub fn parse_target_id(input: &str) -> Option<i64> {
    let s = input.trim();
    if s.is_empty() {
        return None;
    }
    if s.chars().all(|c| c.is_ascii_digit()) {
        let id: i64 = s.parse().ok()?;
        return (id > 0).then_some(id);
    }
    let digit_run = |rest: &str| -> Option<i64> {
        let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
        let id: i64 = digits.parse().ok()?;
        (id > 0).then_some(id)
    };
    if let Some(pos) = s.find("auctionDetail/") {
        if let Some(id) = digit_run(&s[pos + "auctionDetail/".len()..]) {
            return Some(id);
        }
    }
    for marker in ["?id=", "&id="] {
        if let Some(pos) = s.find(marker) {
            if let Some(id) = digit_run(&s[pos + marker.len()..]) {
                return Some(id);
            }
        }
    }
    None
}

fn api_err(e: ApiError) -> String {
    e.message
}

async fn make_preview(state: &Arc<AppState>, info: &LotInfo, list: &[LotBrief], records: &[BidRecord]) -> TargetPreview {
    let auth = state.session.lock().unwrap().clone();
    let eligibility = if let Some(auth) = auth {
        Some(state.client.eligibility(&auth.session, info).await)
    } else {
        None
    };
    TargetPreview::from_parts(info, list, records, eligibility.as_ref())
}

async fn fetch_target(state: &Arc<AppState>, id: i64) -> Result<TargetPreview, String> {
    let info = state.client.lot_info(id).await.map_err(api_err)?;
    if info.pmh_type != 1 {
        return Err(format!("该标的属于暂不支持的竞价类型（pmh_type={}）。首口值守一期只支持“增价竞拍”标的。", info.pmh_type));
    }
    if info.status == 5 {
        return Err("这个标的已经成交，无法再设置首口出价。请粘贴下一场未开始标的的链接。".into());
    }
    if info.status == 4 || info.status == 8 {
        return Err(format!("这个标的已{}，无法设置出价。", if info.status == 4 { "流拍" } else { "撤拍" }));
    }
    let list = state.client.lot_list(info.pmh_id).await.map_err(api_err)?;
    let records = state.client.bid_list(id).await.unwrap_or_default();
    Ok(make_preview(state, &info, &list, &records).await)
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StartGuardRequest {
    pub target_id: i64,
    pub bid_amount: String,
}

#[tauri::command]
pub fn get_snapshot(state: State<'_, Arc<AppState>>) -> AppSnapshot {
    snapshot(&state)
}

#[tauri::command]
pub async fn login_account(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    account: String,
    password: String,
) -> Result<SessionView, String> {
    let shared = state.inner().clone();
    let active = {
        let phase = shared.runtime.lock().unwrap().view.phase;
        phase.is_active()
    };
    if active {
        return Err("值守启用期间不能更换登录账号，请先停止值守。".into());
    }
    let account = account.trim().to_string();
    if account.is_empty() {
        return Err("请输入登录账号。".into());
    }
    if password.is_empty() {
        return Err("请输入登录密码。".into());
    }
    let (session, view) = shared.client.login(&account, &password).await.map_err(api_err)?;
    *shared.session.lock().unwrap() = Some(SessionRecord { session, view: view.clone() });
    if let Some(old) = shared.preview.lock().unwrap().as_mut() {
        old.eligibility = None;
    }
    let current_id = shared.preview.lock().unwrap().as_ref().map(|p| p.id);
    if let Some(id) = current_id {
        if let Ok(preview) = fetch_target(&shared, id).await {
            *shared.preview.lock().unwrap() = Some(preview);
        }
    }
    publish_snapshot(&app, &shared);
    Ok(view)
}

#[tauri::command]
pub fn logout_account(app: AppHandle, state: State<'_, Arc<AppState>>) -> Result<(), String> {
    let shared = state.inner().clone();
    if shared.starting.load(Ordering::SeqCst) || shared.runtime.lock().unwrap().view.phase.is_active() {
        return Err("值守启用期间不能退出登录，请先停止值守。".into());
    }
    *shared.session.lock().unwrap() = None;
    if let Some(preview) = shared.preview.lock().unwrap().as_mut() {
        preview.eligibility = None;
    }
    publish_snapshot(&app, &shared);
    Ok(())
}

#[tauri::command]
pub async fn load_target(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    input: String,
) -> Result<TargetPreview, String> {
    let shared = state.inner().clone();
    let phase = shared.runtime.lock().unwrap().view.phase;
    if phase == GuardPhase::Success {
        return Err("本次运行已经成功完成一次出价。为安全起见，请关闭并重新启动程序后再设置新任务。".into());
    }
    if shared.starting.load(Ordering::SeqCst) || phase.is_active() {
        return Err("值守启用期间不能更换目标，请先停止值守。".into());
    }
    let id = parse_target_id(&input).ok_or_else(|| "没有识别到标的编号。请粘贴完整拍卖详情链接，或直接输入数字标的 ID。".to_string())?;
    let preview = fetch_target(&shared, id).await?;
    *shared.preview.lock().unwrap() = Some(preview.clone());
    publish_snapshot(&app, &shared);
    Ok(preview)
}

#[tauri::command]
pub async fn start_guard(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    request: StartGuardRequest,
) -> Result<GuardView, String> {
    let shared = state.inner().clone();
    if shared.starting.swap(true, Ordering::SeqCst) {
        return Err("正在准备值守，请稍候。".into());
    }
    let result = start_guard_inner(&app, &shared, request).await;
    shared.starting.store(false, Ordering::SeqCst);
    result
}

async fn start_guard_inner(app: &AppHandle, state: &Arc<AppState>, request: StartGuardRequest) -> Result<GuardView, String> {
    {
        let rt = state.runtime.lock().unwrap();
        match rt.view.phase {
            GuardPhase::Success => return Err("本次运行已经成功完成一次出价。为安全起见，请关闭并重新启动程序。".into()),
            GuardPhase::Waiting | GuardPhase::Submitting => return Err("已有一个值守任务正在运行。".into()),
            _ => {}
        }
        if rt.guard.is_some() {
            return Err("已有一个值守任务正在运行。".into());
        }
    }

    let auth = state.session.lock().unwrap().clone().ok_or_else(|| "请先登录平台账号，再启用值守。".to_string())?;
    let bid = Money::parse(&request.bid_amount).map_err(|_| "出价金额格式不正确。请输入最多两位小数的正数，例如 740000 或 740000.00。".to_string())?;
    if bid.cents() <= 0 {
        return Err("出价金额必须大于 0。".into());
    }

    // Always re-read fresh server state at arm time. Never trust cached UI data.
    let info = state.client.lot_info(request.target_id).await.map_err(api_err)?;
    if info.pmh_type != 1 {
        return Err("首口值守一期只支持增价竞拍（pmh_type=1）标的。".into());
    }
    validate_first_bid(info.start_price, info.increment, bid)?;
    let list = state.client.lot_list(info.pmh_id).await.map_err(api_err)?;
    let target_brief = list.iter().find(|l| l.id == info.id).ok_or_else(|| "本场标的列表中没有找到目标，请刷新标的链接。".to_string())?;
    if target_brief.status != 1 {
        let label = match target_brief.status {
            2 => "自由竞价中",
            3 => "限时竞价中",
            5 => "已成交",
            4 => "已流拍",
            8 => "已撤拍",
            _ => "已不再是“未开始”",
        };
        return Err(format!("目标当前为「{label}」，只能在标的未开始时启用值守。请刷新目标状态后再决定。"));
    }
    let eligibility = state.client.eligibility(&auth.session, &info).await;
    let mut preview = TargetPreview::from_parts(&info, &list, &[], Some(&eligibility));
    let records = state.client.bid_list(info.id).await.unwrap_or_default();
    preview.highest_bid_cents = records.iter().filter_map(|r| Money::parse(&r.dangqianjia).ok()).map(|m| m.cents()).max();
    preview.highest_bid = preview.highest_bid_cents.map(Money::from_cents).map(Money::plain);

    if !eligibility.is_eligible() {
        let detail = if eligibility.detail.is_empty() { eligibility.label.clone() } else { format!("{}：{}", eligibility.label, eligibility.detail) };
        return Err(format!("当前账号还不具备该标的的出价资格（{detail}）。值守已取消，没有发送任何出价。"));
    }
    let paddle = eligibility.paddle.clone().unwrap_or_default();
    if paddle.trim().is_empty() {
        return Err("平台没有返回竞买号，不能启用实盘出价。".into());
    }
    *state.preview.lock().unwrap() = Some(preview.clone());

    let seq = state.run_seq.fetch_add(1, Ordering::SeqCst);
    let run_id = format!("{}-{}", Utc::now().timestamp_millis(), seq);
    let target_seq = target_brief.seq;
    let total_lots = list.len();
    let initial_view = GuardView {
        run_id: run_id.clone(),
        phase: GuardPhase::Waiting,
        message: "正在启动值守…".into(),
        bid_amount_cents: Some(bid.cents()),
        bid_amount: Some(bid.plain()),
        started_at_ms: Some(Utc::now().timestamp_millis()),
        paddle: if paddle.trim().is_empty() { None } else { Some(paddle.clone()) },
        progress: Some(QueueProgress {
            target_seq,
            total_lots,
            active_seq: preview.active_lot.as_ref().map(|a| a.seq),
            active_title: preview.active_lot.as_ref().map(|a| a.title.clone()),
            active_status: preview.active_lot.as_ref().map(|a| a.status),
        }),
        ..GuardView::default()
    };
    let ctx = RunContext {
        run_id: run_id.clone(),
        lot: info,
        bid,
        session: auth.session,
        paddle,
        total_lots,
        target_seq,
    };
    let (cancel_tx, cancel_rx) = watch::channel(false);
    let task_state = state.clone();
    let task_app = app.clone();
    let mut rt = state.runtime.lock().unwrap();
    rt.view = initial_view.clone();
    rt.guard = None;
    let join = tokio::spawn(run_guard(task_state, task_app, ctx, cancel_rx));
    rt.guard = Some(ActiveGuard { cancel: cancel_tx, join });
    drop(rt);
    publish_snapshot(app, state);
    Ok(initial_view)
}

#[tauri::command]
pub fn stop_guard(app: AppHandle, state: State<'_, Arc<AppState>>) -> Result<GuardView, String> {
    let shared = state.inner().clone();
    let mut rt = shared.runtime.lock().unwrap();
    match rt.view.phase {
        GuardPhase::Waiting => {}
        GuardPhase::Submitting => return Err("平台已开放目标，正在提交中，已经无法撤回这次出价。请等待平台返回结果。".into()),
        GuardPhase::Idle => return Err("当前没有正在值守的任务。".into()),
        _ => return Err("自动值守已经结束，无需停止。".into()),
    }
    rt.view.phase = GuardPhase::Stopped;
    rt.view.message = "已停止值守，未提交任何出价。".into();
    let line = log_line(&mut rt.view, "warn", "值守已人工停止。未提交出价。");
    shared.persist_log(&rt.view.run_id, &line);
    let active = rt.guard.take();
    let view = rt.view.clone();
    drop(rt);
    if let Some(active) = active {
        let _ = active.cancel.send(true);
        active.join.abort();
    }
    publish_snapshot(&app, &shared);
    Ok(view)
}

#[tauri::command]
pub fn open_log_folder(state: State<'_, Arc<AppState>>) -> Result<String, String> {
    let dir = state.log_dir.clone();
    fs::create_dir_all(&dir).map_err(|e| format!("无法创建日志目录：{e}"))?;
    #[cfg(target_os = "windows")]
    let opener = "explorer";
    #[cfg(target_os = "macos")]
    let opener = "open";
    #[cfg(all(unix, not(target_os = "macos")))]
    let opener = "xdg-open";
    std::process::Command::new(opener).arg(&dir).spawn().map_err(|e| format!("无法打开日志目录：{e}"))?;
    Ok(dir.to_string_lossy().to_string())
}

#[tauri::command]
pub fn quit_app(app: AppHandle) {
    app.exit(0);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_auction_links_and_ids() {
        assert_eq!(parse_target_id("14925"), Some(14925));
        assert_eq!(parse_target_id("https://www.zhongzepaimai.com/#/auctionDetail/14925?id=14925&ispaimaih=false"), Some(14925));
        assert_eq!(parse_target_id("https://www.zhongzepaimai.com/auctionDetail/14925"), Some(14925));
        assert_eq!(parse_target_id("https://x.test/path?id=88&x=1"), Some(88));
        assert_eq!(parse_target_id("not a link"), None);
        assert_eq!(parse_target_id("0"), None);
    }
}
