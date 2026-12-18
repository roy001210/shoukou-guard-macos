use crate::money::Money;
use chrono::{DateTime, Utc};
use md5::{Digest, Md5};
use reqwest::header::{HeaderMap, ACCEPT, CONTENT_TYPE, DATE, ORIGIN, REFERER};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Arc;
use std::time::Duration;

pub const DEFAULT_API_BASE: &str = "https://api.zhongzepaimai.com/";

#[derive(Debug, Clone)]
pub struct Session {
    pub apptoken: String,
    pub member_id: i64,
    pub account: String,
}

#[derive(Debug, Clone)]
pub struct ApiError {
    pub kind: &'static str,
    pub message: String,
}

impl ApiError {
    fn new(kind: &'static str, message: impl Into<String>) -> Self {
        Self { kind, message: message.into() }
    }
}

#[derive(Debug, Clone)]
pub struct Envelope {
    pub code: i64,
    pub msg: String,
    pub data: Value,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionView {
    pub member_id: i64,
    pub account: String,
    pub masked_account: String,
}

#[derive(Debug, Clone)]
pub struct LotInfo {
    pub id: i64,
    pub pmh_id: i64,
    pub parent_id: i64,
    pub seq: i64,
    pub title: String,
    pub auction_name: String,
    pub status: i64,
    pub status_name: String,
    pub start_price: Money,
    pub increment: Money,
    pub deposit: Money,
    pub reserve_flag: String,
    pub pmh_type: i64,
    pub scheduled_start: String,
    pub commission_note: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LotBrief {
    pub id: i64,
    pub seq: i64,
    pub status: i64,
    pub title: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct BidRecord {
    #[serde(default, deserialize_with = "de_flexible_i64")]
    pub id: i64,
    #[serde(default, deserialize_with = "de_flexible_i64")]
    pub bd_id: i64,
    #[serde(default, deserialize_with = "de_flexible_i64")]
    pub member_id: i64,
    #[serde(default, deserialize_with = "de_flexible_string")]
    pub jingpaihaopai: String,
    #[serde(default, deserialize_with = "de_flexible_string")]
    pub dangqianjia: String,
    #[serde(default, deserialize_with = "de_flexible_i64")]
    pub addtime: i64,
    #[serde(default, deserialize_with = "de_flexible_string")]
    pub addtime_name: String,
}

#[derive(Debug, Clone)]
pub struct Eligibility {
    /// `eligible`, `pending_deposit`, `not_registered`, or `unknown`.
    pub state: &'static str,
    pub label: String,
    pub detail: String,
    pub paddle: Option<String>,
}

impl Eligibility {
    pub fn is_eligible(&self) -> bool {
        self.state == "eligible" && self.paddle.as_deref().is_some_and(|p| !p.is_empty())
    }
}

#[derive(Clone)]
pub struct ApiClient {
    http: reqwest::Client,
    base: String,
    server_offset_ms: Arc<AtomicI64>,
}

impl ApiClient {
    pub fn new(base: String) -> Result<Self, ApiError> {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(5))
            .pool_idle_timeout(Duration::from_secs(90))
            .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36")
            .build()
            .map_err(|e| ApiError::new("network", format!("初始化网络客户端失败：{e}")))?;
        let mut base = base.trim().to_string();
        if !base.ends_with('/') {
            base.push('/');
        }
        Ok(Self { http, base, server_offset_ms: Arc::new(AtomicI64::new(0)) })
    }

    pub fn default_base() -> String {
        std::env::var("SHOUKOU_API_BASE")
            .ok()
            .filter(|v| !v.trim().is_empty())
            .unwrap_or_else(|| DEFAULT_API_BASE.to_string())
    }

    pub fn server_offset_ms(&self) -> i64 {
        self.server_offset_ms.load(Ordering::Relaxed)
    }

    fn signed_fields(session: Option<&Session>) -> Map<String, Value> {
        let ts = Utc::now().timestamp().to_string();
        let first = md5_hex(ts.as_bytes());
        let token = md5_hex(format!("{first}zkduem").as_bytes());
        let mut map = Map::new();
        map.insert("token".into(), Value::String(token));
        map.insert("timestamp".into(), Value::String(ts));
        map.insert("newban".into(), Value::from(399));
        if let Some(session) = session {
            map.insert("type".into(), Value::from(1));
            map.insert("apptoken".into(), Value::String(session.apptoken.clone()));
        }
        map
    }

    async fn post(&self, path: &str, mut fields: Value, session: Option<&Session>, timeout: Duration) -> Result<Envelope, ApiError> {
        let obj = fields.as_object_mut().ok_or_else(|| ApiError::new("parse", "请求参数格式错误"))?;
        for (k, v) in Self::signed_fields(session) {
            obj.entry(k).or_insert(v);
        }
        let url = format!("{}{}", self.base, path.trim_start_matches('/'));
        let mut headers = HeaderMap::new();
        headers.insert(ACCEPT, "application/json, text/plain, */*".parse().unwrap());
        headers.insert(CONTENT_TYPE, "application/json".parse().unwrap());
        headers.insert(ORIGIN, "https://www.zhongzepaimai.com".parse().unwrap());
        headers.insert(REFERER, "https://www.zhongzepaimai.com/".parse().unwrap());
        let sent_at = Utc::now().timestamp_millis();
        let response = self.http.post(&url).headers(headers).json(&fields).timeout(timeout).send().await
            .map_err(|e| ApiError::new(if e.is_timeout() { "timeout" } else { "network" }, format!("无法连接平台：{e}")))?;
        let status = response.status();
        if let Some(date) = response.headers().get(DATE).and_then(|v| v.to_str().ok()) {
            if let Ok(server_time) = DateTime::parse_from_rfc2822(date) {
                let offset = server_time.timestamp_millis() - sent_at;
                self.server_offset_ms.store(offset, Ordering::Relaxed);
            }
        }
        let bytes = response.bytes().await.map_err(|e| ApiError::new("network", format!("读取平台响应失败：{e}")))?;
        if !status.is_success() {
            let snippet = String::from_utf8_lossy(&bytes).chars().take(120).collect::<String>();
            return Err(ApiError::new("http", format!("平台暂时返回 HTTP {}。{}", status.as_u16(), if snippet.trim().is_empty() { "请稍后重试。" } else { "" })));
        }
        let value: Value = serde_json::from_slice(&bytes).map_err(|e| ApiError::new("parse", format!("平台返回了无法识别的数据：{e}")))?;
        let code = value.get("code").and_then(value_i64).ok_or_else(|| ApiError::new("parse", "平台响应缺少状态码"))?;
        let msg = value.get("msg").and_then(Value::as_str).unwrap_or("").to_string();
        let data = value.get("data").cloned().unwrap_or(Value::Null);
        Ok(Envelope { code, msg, data })
    }

    pub async fn login(&self, account: &str, password: &str) -> Result<(Session, SessionView), ApiError> {
        let payload = json!({ "mobile": account, "password": password });
        let env = self.post("ypwapi/login", payload, None, Duration::from_secs(12)).await?;
        if env.code != 1 {
            return Err(ApiError::new("server", if env.msg.is_empty() { "登录失败，请检查账号和密码".to_string() } else { env.msg }));
        }
        let apptoken = env.data.get("apptoken").and_then(Value::as_str).unwrap_or("").to_string();
        if apptoken.is_empty() {
            return Err(ApiError::new("parse", "登录成功但平台没有返回会话凭证，请联系维护者"));
        }
        let member_id = env.data.get("id").and_then(value_i64)
            .ok_or_else(|| ApiError::new("parse", "登录响应缺少用户编号"))?;
        let account_display = env.data.get("mobile").and_then(|v| value_string(v)).unwrap_or_else(|| account.to_string());
        let session = Session { apptoken, member_id, account: account.to_string() };
        let view = SessionView { member_id, account: account_display.clone(), masked_account: mask_account(&account_display) };
        Ok((session, view))
    }

    pub async fn lot_info(&self, id: i64) -> Result<LotInfo, ApiError> {
        let env = self.post("ypwapi/biaodi/biaodiinfo", json!({ "id": id }), None, Duration::from_secs(8)).await?;
        if env.code != 1 {
            return Err(ApiError::new("server", if env.msg.is_empty() { "读取标的失败".into() } else { env.msg }));
        }
        let d = env.data;
        if !d.is_object() {
            return Err(ApiError::new("parse", "标的数据为空"));
        }
        let start_price = Money::from_json(d.get("bd_qipaijia").ok_or_else(|| ApiError::new("parse", "缺少起拍价"))?)
            .map_err(|_| ApiError::new("parse", "起拍价格式异常"))?;
        let increment = Money::from_json(d.get("bd_jiajiafudu").ok_or_else(|| ApiError::new("parse", "缺少加价幅度"))?)
            .map_err(|_| ApiError::new("parse", "加价幅度格式异常"))?;
        let deposit = d.get("bd_baozhengjin").and_then(|v| Money::from_json(v).ok()).unwrap_or_default();
        let info = LotInfo {
            id: field_i64(&d, "id").ok_or_else(|| ApiError::new("parse", "缺少标的编号"))?,
            pmh_id: field_i64(&d, "pmh_id").ok_or_else(|| ApiError::new("parse", "缺少拍卖会编号"))?,
            parent_id: field_i64(&d, "parentid").unwrap_or(0),
            seq: field_i64(&d, "bd_seq").unwrap_or(0),
            title: field_string(&d, "bd_title"),
            auction_name: field_string(&d, "pmh_name"),
            status: field_i64(&d, "bd_status").unwrap_or(0),
            status_name: field_string(&d, "bd_status_name"),
            start_price,
            increment,
            deposit,
            reserve_flag: field_string(&d, "bd_baoliujia"),
            pmh_type: field_i64(&d, "pmh_type").unwrap_or(0),
            scheduled_start: field_string(&d, "start_time_name"),
            commission_note: field_string(&d, "yongjin"),
        };
        Ok(info)
    }

    pub async fn lot_list(&self, pmh_id: i64) -> Result<Vec<LotBrief>, ApiError> {
        let env = self.post("ypwapi/biaodi/xq_bdlist", json!({ "pmh_id": pmh_id }), None, Duration::from_secs(5)).await?;
        if env.code != 1 {
            return Err(ApiError::new("server", if env.msg.is_empty() { "读取本场标的列表失败".into() } else { env.msg }));
        }
        let mut lots = Vec::new();
        if let Some(arr) = env.data.as_array() {
            for item in arr {
                if let (Some(id), Some(seq), Some(title)) = (item.get("id").and_then(value_i64), item.get("bd_seq").and_then(value_i64), item.get("bd_title").and_then(Value::as_str)) {
                    lots.push(LotBrief { id, seq, status: item.get("bd_status").and_then(value_i64).unwrap_or(0), title: title.to_string() });
                }
            }
        }
        lots.sort_by_key(|l| l.seq);
        Ok(lots)
    }

    pub async fn bid_list(&self, bd_id: i64) -> Result<Vec<BidRecord>, ApiError> {
        let env = self.post("ypwapi/chujia/list", json!({ "bd_id": bd_id, "page": 0 }), None, Duration::from_secs(5)).await?;
        if env.code != 1 {
            return Err(ApiError::new("server", if env.msg.is_empty() { "读取出价记录失败".into() } else { env.msg }));
        }
        let mut records = Vec::new();
        if let Some(arr) = env.data.as_array() {
            for item in arr {
                if let Ok(r) = serde_json::from_value::<BidRecord>(item.clone()) {
                    records.push(r);
                }
            }
        }
        Ok(records)
    }

    pub async fn eligibility(&self, session: &Session, target: &LotInfo) -> Eligibility {
        let payload = json!({
            "bd_id": target.id,
            "parentid": target.parent_id,
            "member_id": session.member_id,
        });
        let env = match self.post("ypwapi/member/bmverify", payload, Some(session), Duration::from_secs(8)).await {
            Ok(e) => e,
            Err(e) => {
                return Eligibility {
                    state: "unknown",
                    label: "资格核验失败".into(),
                    detail: e.message,
                    paddle: None,
                }
            }
        };
        if env.code != 1 {
            if env.msg.contains("登录") || env.msg.to_lowercase().contains("token") {
                return Eligibility {
                    state: "unknown",
                    label: "登录状态可能已失效".into(),
                    detail: env.msg,
                    paddle: None,
                };
            }
            return Eligibility {
                state: "not_registered",
                label: "尚未报名该标的".into(),
                detail: if env.msg.is_empty() { "当前账号没有该标的的有效报名记录。".into() } else { env.msg },
                paddle: None,
            };
        }
        if env.data.is_number() {
            return Eligibility {
                state: "not_registered",
                label: "尚未报名该标的".into(),
                detail: "请先完成实名认证并报名，按公告要求缴纳保证金。".into(),
                paddle: None,
            };
        }
        let status = env.data.get("status").and_then(value_i64).unwrap_or(-99);
        let paddle = env.data.get("jingpaihaopai").and_then(value_string).filter(|p| !p.is_empty());
        match status {
            1 => Eligibility {
                state: "eligible",
                label: "报名已通过 · 可参与".into(),
                detail: paddle.as_ref().map(|p| format!("竞买号 {p}")).unwrap_or_else(|| "竞买号已下发".into()),
                paddle,
            },
            0 => Eligibility {
                state: "pending_deposit",
                label: "已提交报名 · 待确认保证金".into(),
                detail: "需拍卖企业确认保证金到账后，系统才会开放出价。".into(),
                paddle,
            },
            other => Eligibility {
                state: "unknown",
                label: "报名状态待确认".into(),
                detail: format!("平台返回的报名状态为 {other}，请以官网页面为准。"),
                paddle,
            },
        }
    }

    pub async fn place_bid(&self, session: &Session, req: &BidRequest) -> Result<Envelope, ApiError> {
        let payload = json!({
            "bd_id": req.bd_id,
            "member_id": session.member_id,
            "jingpaihaopai": req.paddle,
            "chujia": req.increment.json_number().map_err(|_| ApiError::new("parse", "加价金额异常"))?,
            "dangqianjia": req.new_price.json_number().map_err(|_| ApiError::new("parse", "出价金额异常"))?,
        });
        self.post("ypwapi/biaodi/chujia_bd", payload, Some(session), Duration::from_secs(7)).await
    }

    pub async fn find_accepted_bid(&self, session: &Session, target_id: i64, bid: Money) -> Result<Option<BidRecord>, ApiError> {
        let records = self.bid_list(target_id).await?;
        Ok(records.into_iter().find(|r| {
            let amount_matches = Money::parse(&r.dangqianjia).map(|m| m == bid).unwrap_or(false);
            r.bd_id == target_id && amount_matches && r.member_id == session.member_id
        }))
    }
}

#[derive(Debug, Clone)]
pub struct BidRequest {
    pub bd_id: i64,
    pub paddle: String,
    /// Difference from the current highest price. For the first bid this is
    /// `new_price - starting_price`.
    pub increment: Money,
    pub new_price: Money,
}

fn md5_hex(bytes: &[u8]) -> String {
    let mut hasher = Md5::new();
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
}

fn value_i64(v: &Value) -> Option<i64> {
    match v {
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64)),
        Value::String(s) => s.trim().parse::<i64>().ok(),
        _ => None,
    }
}

fn value_string(v: &Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn de_flexible_i64<'de, D>(deserializer: D) -> Result<i64, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Value::deserialize(deserializer)?;
    value_i64(&value).ok_or_else(|| <D::Error as serde::de::Error>::custom("expected an integer or numeric string"))
}

fn de_flexible_string<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value = Value::deserialize(deserializer)?;
    value_string(&value).ok_or_else(|| <D::Error as serde::de::Error>::custom("expected a string or number"))
}

fn field_i64(obj: &Value, key: &str) -> Option<i64> {
    obj.get(key).and_then(value_i64)
}

fn field_string(obj: &Value, key: &str) -> String {
    obj.get(key).and_then(Value::as_str).unwrap_or("").to_string()
}

fn mask_account(account: &str) -> String {
    let chars: Vec<char> = account.chars().collect();
    if chars.len() <= 4 {
        return "****".to_string();
    }
    if chars.len() <= 7 {
        return format!("{}****{}", chars[0], chars[chars.len() - 1]);
    }
    format!("{}****{}", chars[..3].iter().collect::<String>(), chars[chars.len() - 4..].iter().collect::<String>())
}

pub fn validate_first_bid(start_price: Money, increment: Money, bid: Money) -> Result<Money, String> {
    if increment.cents() <= 0 {
        return Err("平台返回的加价幅度异常，无法校验出价。".into());
    }
    if bid <= start_price {
        let min = start_price.checked_add(increment).unwrap_or(start_price);
        return Err(format!("首口出价必须高于起拍价。按当前规则，最低可填 {} 元。", min.plain()));
    }
    let diff = bid.checked_sub(start_price).ok_or_else(|| "出价金额异常。".to_string())?;
    if diff.cents() % increment.cents() != 0 {
        return Err(format!("加价幅度必须是 {} 元的整数倍。", increment.plain()));
    }
    Ok(diff)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_first_bid_rules() {
        let start = Money::parse("600000").unwrap();
        let inc = Money::parse("5000").unwrap();
        assert!(validate_first_bid(start, inc, Money::parse("600000").unwrap()).is_err());
        assert_eq!(validate_first_bid(start, inc, Money::parse("605000").unwrap()).unwrap(), inc);
        assert_eq!(validate_first_bid(start, inc, Money::parse("740000").unwrap()).unwrap().plain(), "140000.00");
        assert!(validate_first_bid(start, inc, Money::parse("742000").unwrap()).is_err());
    }

    #[test]
    fn masks_account() {
        assert_eq!(mask_account("13800138000"), "138****8000");
        assert_eq!(mask_account("abc"), "****");
    }

    #[test]
    fn parses_bid_records_with_mixed_number_and_string_ids() {
        // The live API has returned both shapes in the same bid-history array.
        let numeric_shape = json!({
            "id": 338298, "bd_id": 14925, "member_id": 31980, "jingpaihaopai": "R8539",
            "chujia": "145000.00", "dangqianjia": "745000.00", "addtime": 1797564591,
            "addtime_name": "2026-12-18 11:29:51"
        });
        let string_shape = json!({
            "id": "338299", "bd_id": "14925", "member_id": "33403", "jingpaihaopai": "Z8249",
            "chujia": "5000.00", "dangqianjia": "750000.00", "addtime": "1797564594",
            "addtime_name": "2026-12-18 11:29:54"
        });
        let a: BidRecord = serde_json::from_value(numeric_shape).unwrap();
        let b: BidRecord = serde_json::from_value(string_shape).unwrap();
        assert_eq!(a.member_id, 31980);
        assert_eq!(a.bd_id, 14925);
        assert_eq!(b.id, 338299);
        assert_eq!(b.member_id, 33403);
        assert_eq!(b.dangqianjia, "750000.00");
        assert_eq!(b.addtime_name, "2026-12-18 11:29:54");
    }

    #[tokio::test]
    #[ignore = "live read-only smoke test; hits the public platform API"]
    async fn live_public_lot_list_smoke() {
        let client = ApiClient::new(DEFAULT_API_BASE.to_string()).unwrap();
        let lots = client.lot_list(9545).await.expect("public read-only lot list should respond");
        assert!(!lots.is_empty(), "the public lot list should not be empty");
        let bids = client.bid_list(14925).await.expect("public read-only bid history should respond");
        assert!(bids.iter().any(|b| b.member_id > 0), "real bid records should deserialize with positive member ids");
    }
}
