//! Volcengine Ark control-plane access for Coding/Agent Plan quota — the
//! Volcengine V4 (HMAC-SHA256) request signature plus the
//! `open.volcengineapi.com` Ark client for `GetCodingPlanUsage` and
//! `GetAFPUsage`.
//!
//! Wire facts: the plans' inference keys (data plane,
//! `ark.<region>.volces.com/api/coding/v3` and `/api/plan/v3`) cannot read
//! quota; both usage queries are control-plane OpenAPI actions that only
//! accept the **account Access Key pair** (AccessKeyID + SecretAccessKey)
//! — the same "only account-level credentials read quota" family as
//! Tencent Hy (official Base URL and authentication policy). Coding Plan
//! reads `GetCodingPlanUsage` (percent per window); Agent Plan reads
//! `GetAFPUsage` (Agent 燃料值 AFP points, `Quota`/`Used` per window —
//! official get-afp-usage-api doc). The signature follows Volcengine's
//! own SDK (`volc-sdk-golang base/sign.go GetSignRequest`): HMAC-SHA256
//! over the canonical request with the signed headers sorted
//! (`content-type;host;x-content-sha256;x-date`), the scope
//! `date/region/ark/request`, and a key chain derived from the bare
//! Secret. `volc_authorization_matches_the_sdk` pins signatures the SDK
//! made (captured 2026-10-09T08:30:15Z).

use hmac::{Hmac, Mac};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::error::QuotaError;
use crate::tencent::civil_from_days;
use crate::transport::{HttpRequest, HttpResponse, HttpTransport, Method};

pub const VOLC_OPENAPI_HOST: &str = "open.volcengineapi.com";
pub const VOLC_API_VERSION: &str = "2024-01-01";
/// CLAT's Coding Plan presets pin `ark.cn-beijing.volces.com`.
pub const DEFAULT_REGION: &str = "cn-beijing";
const SERVICE: &str = "ark";
const CONTENT_TYPE: &str = "application/json";
const SIGNED_HEADERS: &str = "content-type;host;x-content-sha256;x-date";

type HmacSha256 = Hmac<Sha256>;

/// Volcengine account Access Key pair — never the Coding Plan API key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VolcCredential {
    pub access_key_id: String,
    pub secret_access_key: String,
}

fn hmac_bytes(key: &[u8], message: &[u8]) -> Vec<u8> {
    let mut mac = HmacSha256::new_from_slice(key).expect("hmac accepts any key length");
    mac.update(message);
    mac.finalize().into_bytes().to_vec()
}

fn sha256_hex(data: &[u8]) -> String {
    hex(&Sha256::digest(data))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// UTC `YYYYMMDDThhmmssZ` for the epoch second (the `X-Date` header).
fn utc_datetime(timestamp_secs: u64) -> String {
    let (year, month, day) = civil_from_days(timestamp_secs / 86_400);
    let (hour, minute, second) = (
        (timestamp_secs % 86_400) / 3_600,
        (timestamp_secs % 3_600) / 60,
        timestamp_secs % 60,
    );
    format!("{year:04}{month:02}{day:02}T{hour:02}{minute:02}{second:02}Z")
}

/// One plan-usage action's outcome: the live windows, or the control
/// plane's reclaimed-lifecycle answer that carries no windows at all.
///
/// Wire facts (live 2026-12-18): a reclaimed subscription answers
/// `{"Status":"Reclaimed","UpdateTimestamp":…,"HasReward":false}` with no
/// usage rows — a plan state, not a failure and not a shape error. Only
/// the live-verified status value is recognized; unknown statuses without
/// windows stay shape errors (fail-closed).
#[derive(Debug, Clone, PartialEq)]
pub enum PlanUsage {
    Windows(Vec<VolcUsageWindow>),
    Reclaimed,
}

/// `Result` carries the plan lifecycle instead of usage rows once the
/// subscription was reclaimed (both usage actions share the convention).
fn plan_was_reclaimed(result: &Value) -> bool {
    result.get("Status").and_then(Value::as_str) == Some("Reclaimed")
}

/// One Coding Plan usage window as the provider reports it: the share
/// **used** (0..100) and the reset instant (epoch **seconds**, as sent).
#[derive(Debug, Clone, PartialEq)]
pub struct VolcUsageWindow {
    pub window_hours: u64,
    pub used_percent: f64,
    pub reset_at_ms: Option<u64>,
}

/// `Level` → window hours (`session` is the rolling 5-hour window).
/// Unknown levels stay out — no invented windows.
fn level_window_hours(level: &str) -> Option<u64> {
    match level {
        "session" => Some(5),
        "weekly" => Some(168),
        "monthly" => Some(720),
        _ => None,
    }
}

/// The V4 `Authorization` header (plus `X-Date` and `X-Content-Sha256`
/// values) for a POST to the control plane's `/` with `query` and `body`.
pub fn volc_authorization(
    credential: &VolcCredential,
    region: &str,
    timestamp_secs: u64,
    action: &str,
    payload: &[u8],
) -> (String, String, String) {
    let x_date = utc_datetime(timestamp_secs);
    let date = &x_date[..8];
    let content_sha = sha256_hex(payload);
    // Action < Version sorts first; both are already percent-safe.
    let query = format!("Action={action}&Version={VOLC_API_VERSION}");
    let canonical_request = format!(
        "POST\n/\n{query}\ncontent-type:{CONTENT_TYPE}\nhost:{VOLC_OPENAPI_HOST}\nx-content-sha256:{content_sha}\nx-date:{x_date}\n\n{SIGNED_HEADERS}\n{content_sha}"
    );
    let scope = format!("{date}/{region}/{SERVICE}/request");
    let string_to_sign = format!(
        "HMAC-SHA256\n{x_date}\n{scope}\n{}",
        sha256_hex(canonical_request.as_bytes()),
    );
    let mut key = hmac_bytes(credential.secret_access_key.as_bytes(), date.as_bytes());
    for part in [region, SERVICE, "request"] {
        key = hmac_bytes(&key, part.as_bytes());
    }
    let signature = hex(&hmac_bytes(&key, string_to_sign.as_bytes()));
    (
        format!(
            "HMAC-SHA256 Credential={}/{scope}, SignedHeaders={SIGNED_HEADERS}, Signature={signature}",
            credential.access_key_id,
        ),
        x_date,
        content_sha,
    )
}

pub struct VolcArkClient<'a> {
    transport: &'a dyn HttpTransport,
    credential: VolcCredential,
    region: String,
    /// Overrideable clock for tests (epoch seconds).
    now: Option<u64>,
}

impl<'a> VolcArkClient<'a> {
    pub fn new(transport: &'a dyn HttpTransport, credential: VolcCredential) -> Self {
        Self {
            transport,
            credential,
            region: DEFAULT_REGION.into(),
            now: None,
        }
    }

    /// `GetCodingPlanUsage` — the Coding Plan's 5-hour/weekly/monthly
    /// usage windows, or its reclaimed lifecycle answer.
    pub fn coding_plan_usage(&self) -> Result<PlanUsage, QuotaError> {
        let response = self.call("GetCodingPlanUsage")?;
        parse_coding_plan_usage(&response)
    }

    /// `GetAFPUsage` — the Agent Plan's AFP 燃料值 across the
    /// 5-hour/daily/weekly/monthly windows (official get-afp-usage-api
    /// doc; same control plane, same account AK/SK), or the same
    /// reclaimed lifecycle answer.
    pub fn afp_usage(&self) -> Result<PlanUsage, QuotaError> {
        let response = self.call("GetAFPUsage")?;
        parse_afp_usage(&response)
    }

    fn call(&self, action: &str) -> Result<Value, QuotaError> {
        let timestamp = self.now.unwrap_or_else(|| {
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|elapsed| elapsed.as_secs())
                .unwrap_or_default()
        });
        let payload = "{}";
        let (authorization, x_date, content_sha) = volc_authorization(
            &self.credential,
            &self.region,
            timestamp,
            action,
            payload.as_bytes(),
        );
        let response: HttpResponse = self.transport.send(HttpRequest {
            method: Method::Post,
            url: format!("https://{VOLC_OPENAPI_HOST}/?Action={action}&Version={VOLC_API_VERSION}"),
            headers: vec![
                ("Content-Type".into(), CONTENT_TYPE.into()),
                ("Host".into(), VOLC_OPENAPI_HOST.into()),
                ("Authorization".into(), authorization),
                ("X-Date".into(), x_date),
                ("X-Content-Sha256".into(), content_sha),
            ],
            body: Some(payload.to_string()),
        })?;
        if response.status >= 400 {
            return Err(QuotaError::Http(response.status, response.body));
        }
        let raw: Value = serde_json::from_str(&response.body)
            .map_err(|error| QuotaError::shape(format!("volcengine response: {error}")))?;
        if let Some(error) = raw
            .get("ResponseMetadata")
            .and_then(|meta| meta.get("Error"))
        {
            let code = error
                .get("Code")
                .and_then(Value::as_str)
                .unwrap_or("VolcengineError");
            let message = error
                .get("Message")
                .and_then(Value::as_str)
                .unwrap_or_default();
            return Err(QuotaError::envelope(code, message));
        }
        raw.get("Result")
            .cloned()
            .ok_or_else(|| QuotaError::shape("volcengine response has no Result envelope"))
    }
}

/// `Result.QuotaUsage[]`: `Level` session/weekly/monthly, `Percent` is the
/// share used (number or numeric string), `ResetTimestamp` is epoch
/// seconds. Unknown levels are dropped, missing resets stay absent. A
/// result without `QuotaUsage` rows is the reclaimed lifecycle when the
/// control plane says so; anything else stays a shape error.
pub fn parse_coding_plan_usage(result: &Value) -> Result<PlanUsage, QuotaError> {
    let Some(rows) = result.get("QuotaUsage").and_then(Value::as_array) else {
        if plan_was_reclaimed(result) {
            return Ok(PlanUsage::Reclaimed);
        }
        return Err(QuotaError::shape(
            "coding plan usage has no QuotaUsage rows",
        ));
    };
    let mut windows = Vec::new();
    for row in rows {
        let Some(window_hours) = row
            .get("Level")
            .and_then(Value::as_str)
            .and_then(level_window_hours)
        else {
            continue;
        };
        let Some(used_percent) = numeric(row.get("Percent")) else {
            continue;
        };
        let reset_at_ms = row
            .get("ResetTimestamp")
            .and_then(|value| numeric(Some(value)))
            .filter(|seconds| *seconds > 0.0 && seconds.fract() == 0.0)
            .map(|seconds| seconds as u64 * 1000);
        windows.push(VolcUsageWindow {
            window_hours,
            used_percent,
            reset_at_ms,
        });
    }
    if windows.is_empty() {
        return Err(QuotaError::shape(
            "coding plan usage carries no known window",
        ));
    }
    Ok(PlanUsage::Windows(windows))
}

fn numeric(value: Option<&Value>) -> Option<f64> {
    let value = value?;
    value
        .as_f64()
        .or_else(|| value.as_str()?.trim().parse().ok())
        .filter(|v| v.is_finite())
}

/// `Result.AFP*` window name → window hours. The daily window only binds
/// vision/voice models and Harness on the vendor side; the account-level
/// readout still reports it for every plan.
fn afp_window_hours(name: &str) -> Option<u64> {
    match name {
        "AFPFiveHour" => Some(5),
        "AFPDaily" => Some(24),
        "AFPWeekly" => Some(168),
        "AFPMonthly" => Some(720),
        _ => None,
    }
}

/// `GetAFPUsage` result: named `AFPFiveHour`/`AFPDaily`/`AFPWeekly`/
/// `AFPMonthly` objects with string-or-number `Quota`/`Used` AFP points
/// (remaining is derived, not reported) and `ResetTime` epoch
/// **milliseconds**. Windows without a positive quota stay out; no known
/// window at all is the reclaimed lifecycle when the control plane says
/// so, and a shape error otherwise.
pub fn parse_afp_usage(result: &Value) -> Result<PlanUsage, QuotaError> {
    let Some(rows) = result.as_object() else {
        return Err(QuotaError::shape("afp usage result is not an object"));
    };
    let mut windows = Vec::new();
    for (name, row) in rows {
        let Some(window_hours) = afp_window_hours(name) else {
            continue;
        };
        let Some(quota) = numeric(row.get("Quota")).filter(|quota| *quota > 0.0) else {
            continue;
        };
        let Some(used) = numeric(row.get("Used")) else {
            continue;
        };
        let reset_at_ms = numeric(row.get("ResetTime"))
            .filter(|ms| *ms > 0.0 && ms.fract() == 0.0)
            .map(|ms| ms as u64);
        windows.push(VolcUsageWindow {
            window_hours,
            used_percent: (100.0 * used / quota).clamp(0.0, 100.0),
            reset_at_ms,
        });
    }
    if windows.is_empty() {
        if plan_was_reclaimed(result) {
            return Ok(PlanUsage::Reclaimed);
        }
        return Err(QuotaError::shape("afp usage carries no known window"));
    }
    // 具名窗口在 JSON 对象里按字母序到达（AFPDaily 先于 AFPFiveHour）；
    // 按窗口时长升序输出，读数展示顺序稳定。
    windows.sort_by_key(|window| window.window_hours);
    Ok(PlanUsage::Windows(windows))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::HttpResponse;
    use std::sync::Mutex;

    struct Scripted {
        response: HttpResponse,
        sent: Mutex<Option<HttpRequest>>,
    }
    impl HttpTransport for Scripted {
        fn send(&self, request: HttpRequest) -> Result<HttpResponse, QuotaError> {
            *self.sent.lock().unwrap() = Some(request);
            Ok(self.response.clone())
        }
    }

    /// SDK-generated signatures (volc-sdk-golang base.GetSignRequest, see
    /// module docs): any deviation in the canonical request, scope or key
    /// chain breaks them.
    #[test]
    fn volc_authorization_matches_the_sdk() {
        let credential = VolcCredential {
            access_key_id: "AKLTexample".into(),
            secret_access_key: "c2VjcmV0LWV4YW1wbGU=".into(),
        };
        let instant = 1_791_534_615; // 2026-10-09T08:30:15Z
        for (region, action, signature) in [
            (
                "cn-beijing",
                "GetCodingPlanUsage",
                "deb80c0cd8bd77768ca40f6d47c7204621c0994428f6ab77e23b76e15dc4c047",
            ),
            (
                "cn-shanghai",
                "GetAFPUsage",
                "8a241be0996c93de4dfcd9e8b1db37494bf63170804fcaebe8380ff7dca2bb23",
            ),
        ] {
            let (auth, x_date, content_sha) =
                volc_authorization(&credential, region, instant, action, b"{}");
            assert_eq!(
                auth,
                format!(
                    "HMAC-SHA256 Credential=AKLTexample/20261009/{region}/ark/request, \
                     SignedHeaders=content-type;host;x-content-sha256;x-date, Signature={signature}"
                ),
                "{action}"
            );
            assert_eq!(x_date, "20261009T083015Z");
            // sha256("{}")
            assert_eq!(
                content_sha,
                "44136fa355b3678a1146ad16f7e8649e94fb4fc21fe77e8310c060f61caaff8a"
            );
        }
        // Any input change must move the signature.
        let (base, ..) = volc_authorization(
            &credential,
            "cn-beijing",
            instant,
            "GetCodingPlanUsage",
            b"{}",
        );
        let (moved, ..) = volc_authorization(
            &credential,
            "cn-beijing",
            instant + 1,
            "GetCodingPlanUsage",
            b"{}",
        );
        assert_ne!(base, moved);
    }

    #[test]
    fn utc_datetime_formats_compact_utc() {
        assert_eq!(utc_datetime(0), "19700101T000000Z");
        assert_eq!(utc_datetime(1_791_534_615), "20261009T083015Z");
        // Day rollover and leap day.
        assert_eq!(utc_datetime(86_399), "19700101T235959Z");
        assert_eq!(utc_datetime(951_782_400), "20000229T000000Z");
    }

    /// The pi-ark-usage fixture shape: used percent (number and numeric
    /// string), reset seconds → ms, unknown level dropped.
    #[test]
    fn coding_plan_usage_maps_windows() {
        let body = r#"{"Result":{"Status":"ok","UpdateTimestamp":1758000000,"QuotaUsage":[
            {"Level":"session","Percent":10.5,"ResetTimestamp":1758100000},
            {"Level":"weekly","Percent":20.25,"ResetTimestamp":1758200000},
            {"Level":"monthly","Percent":"30.75","ResetTimestamp":1758300000},
            {"Level":"daily","Percent":1}]},"ResponseMetadata":{}}"#;
        let transport = Scripted {
            response: HttpResponse {
                status: 200,
                body: body.into(),
            },
            sent: Mutex::new(None),
        };
        let client = VolcArkClient {
            transport: &transport,
            credential: VolcCredential {
                access_key_id: "id".into(),
                secret_access_key: "key".into(),
            },
            region: DEFAULT_REGION.into(),
            now: Some(1_764_000_000),
        };
        let PlanUsage::Windows(windows) = client.coding_plan_usage().unwrap() else {
            panic!("a live plan carries windows");
        };
        assert_eq!(windows.len(), 3);
        assert_eq!(windows[0].window_hours, 5);
        assert_eq!(windows[0].used_percent, 10.5);
        assert_eq!(windows[0].reset_at_ms, Some(1_758_100_000_000));
        assert_eq!(windows[1].window_hours, 168);
        assert_eq!(windows[2].used_percent, 30.75);
        assert_eq!(windows[2].reset_at_ms, Some(1_758_300_000_000));

        let sent = transport
            .sent
            .lock()
            .unwrap()
            .take()
            .expect("request captured");
        assert_eq!(
            sent.url,
            "https://open.volcengineapi.com/?Action=GetCodingPlanUsage&Version=2024-01-01"
        );
        let header = |name: &str| {
            sent.headers
                .iter()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.as_str())
                .unwrap()
                .to_owned()
        };
        assert_eq!(header("Content-Type"), CONTENT_TYPE);
        assert_eq!(header("X-Date"), "20251124T160000Z");
        assert!(header("Authorization").starts_with("HMAC-SHA256 Credential=id/"));
        assert_eq!(sent.body.as_deref(), Some("{}"));
    }

    #[test]
    fn error_envelopes_surface_and_empty_usage_fails_closed() {
        let transport = Scripted {
            response: HttpResponse {
                status: 200,
                body: r#"{"ResponseMetadata":{"Error":{"Code":"AccessDenied","Message":"no ark access"}}}"#.into(),
            },
            sent: Mutex::new(None),
        };
        let client = VolcArkClient::new(
            &transport,
            VolcCredential {
                access_key_id: "id".into(),
                secret_access_key: "key".into(),
            },
        );
        assert_eq!(
            client.coding_plan_usage().unwrap_err(),
            QuotaError::envelope("AccessDenied", "no ark access")
        );
        assert!(parse_coding_plan_usage(&serde_json::json!({"QuotaUsage":[]})).is_err());
        assert!(parse_coding_plan_usage(&serde_json::json!({})).is_err());
        // Unknown plan statuses never invent a state: only the live-verified
        // "Reclaimed" lifecycle answer is a state (mutation guard — widening
        // the match to any Status makes these legs red).
        assert!(parse_coding_plan_usage(&serde_json::json!({"Status":"Expired"})).is_err());
        assert!(parse_coding_plan_usage(&serde_json::json!({"Status":"ok"})).is_err());
        assert!(parse_afp_usage(&serde_json::json!({"Status":"Paused"})).is_err());
        // A missing reset stays absent; zero reset stays absent.
        let PlanUsage::Windows(windows) =
            parse_coding_plan_usage(&serde_json::json!({"QuotaUsage":[
            {"Level":"session","Percent":0,"ResetTimestamp":0}]}))
            .unwrap()
        else {
            panic!("usage rows always parse as windows");
        };
        assert_eq!(windows[0].used_percent, 0.0);
        assert_eq!(windows[0].reset_at_ms, None);
    }

    /// PRE-RED（2026-12-18 活体捕获）：套餐被回收后管控面只答套餐生命
    /// 周期、不带用量行——`GetCodingPlanUsage` 回
    /// `{"Status":"Reclaimed","UpdateTimestamp":…,"HasReward":false}`，
    /// 无 `QuotaUsage`。已回收是一个状态，不是响应形状错误。
    #[test]
    fn coding_plan_usage_reports_a_reclaimed_plan() {
        let body = r#"{"Result":{"Status":"Reclaimed","UpdateTimestamp":1797569416,"HasReward":false},"ResponseMetadata":{}}"#;
        let transport = Scripted {
            response: HttpResponse {
                status: 200,
                body: body.into(),
            },
            sent: Mutex::new(None),
        };
        let client = VolcArkClient {
            transport: &transport,
            credential: VolcCredential {
                access_key_id: "id".into(),
                secret_access_key: "key".into(),
            },
            region: DEFAULT_REGION.into(),
            now: Some(1_797_569_400),
        };
        assert!(
            matches!(client.coding_plan_usage(), Ok(PlanUsage::Reclaimed)),
            "a reclaimed plan is a state, not a shape error"
        );
    }

    /// PRE-RED（同款生命周期应答，Agent Plan 侧对称）：已回收套餐的
    /// `GetAFPUsage` 也只有 `Status`、没有任何具名窗口——同样是状态。
    #[test]
    fn afp_usage_reports_a_reclaimed_plan() {
        let body = r#"{"Result":{"Status":"Reclaimed","UpdateTimestamp":1797569416,"HasReward":false},"ResponseMetadata":{}}"#;
        let transport = Scripted {
            response: HttpResponse {
                status: 200,
                body: body.into(),
            },
            sent: Mutex::new(None),
        };
        let client = VolcArkClient::new(
            &transport,
            VolcCredential {
                access_key_id: "id".into(),
                secret_access_key: "key".into(),
            },
        );
        assert!(
            matches!(client.afp_usage(), Ok(PlanUsage::Reclaimed)),
            "a reclaimed agent plan is a state, not a shape error"
        );
    }

    /// Official get-afp-usage-api shape: PlanType plus four named AFP
    /// windows whose `Quota`/`Used` arrive as strings (points, not
    /// percent) and `ResetTime` is epoch milliseconds.
    #[test]
    fn afp_usage_maps_named_windows_from_points_to_percent() {
        let body = r#"{"Result":{"PlanType":"Small",
            "AFPFiveHour":{"Quota":"2000","Used":"500.5","SubscribeTime":1778788800000,"ResetTime":1778806800000},
            "AFPDaily":{"Quota":"10000","Used":2500,"SubscribeTime":1778716800000,"ResetTime":1778803200000},
            "AFPWeekly":{"Quota":"7000","Used":"7000","SubscribeTime":1778457600000,"ResetTime":1779062400000},
            "AFPMonthly":{"Quota":"20000","Used":"850.5","SubscribeTime":1777939200000,"ResetTime":1780531200000}},
            "ResponseMetadata":{}}"#;
        let transport = Scripted {
            response: HttpResponse {
                status: 200,
                body: body.into(),
            },
            sent: Mutex::new(None),
        };
        let client = VolcArkClient {
            transport: &transport,
            credential: VolcCredential {
                access_key_id: "id".into(),
                secret_access_key: "key".into(),
            },
            region: DEFAULT_REGION.into(),
            now: Some(1_764_000_000),
        };
        let PlanUsage::Windows(windows) = client.afp_usage().unwrap() else {
            panic!("a live agent plan carries windows");
        };
        assert_eq!(windows.len(), 4);
        assert_eq!(windows[0].window_hours, 5);
        assert_eq!(windows[0].used_percent, 25.025);
        assert_eq!(windows[0].reset_at_ms, Some(1_778_806_800_000));
        assert_eq!(windows[1].window_hours, 24);
        assert_eq!(windows[1].used_percent, 25.0);
        // Used == Quota clamps to exactly 100, never above.
        assert_eq!(windows[2].window_hours, 168);
        assert_eq!(windows[2].used_percent, 100.0);
        assert_eq!(windows[3].window_hours, 720);
        let sent = transport
            .sent
            .lock()
            .unwrap()
            .take()
            .expect("request captured");
        assert_eq!(
            sent.url,
            "https://open.volcengineapi.com/?Action=GetAFPUsage&Version=2024-01-01"
        );
    }

    #[test]
    fn afp_usage_skips_degenerate_windows_and_fails_closed() {
        // Zero/missing quota or unreadable used → window dropped, but a
        // remaining valid window keeps the readout alive; nothing known
        // at all is a shape error.
        let PlanUsage::Windows(windows) = parse_afp_usage(&serde_json::json!({
            "PlanType":"Small",
            "AFPFiveHour":{"Quota":"0","Used":"1"},
            "AFPDaily":{"Used":"1"},
            "AFPWeekly":{"Quota":"100","Used":"x"},
            "AFPMonthly":{"Quota":"100","Used":25,"ResetTime":0}
        }))
        .unwrap() else {
            panic!("usage rows always parse as windows");
        };
        assert_eq!(windows.len(), 1);
        assert_eq!(windows[0].window_hours, 720);
        assert_eq!(windows[0].used_percent, 25.0);
        assert_eq!(windows[0].reset_at_ms, None);
        assert!(parse_afp_usage(&serde_json::json!({"PlanType":"Small"})).is_err());
        assert!(parse_afp_usage(&serde_json::json!([])).is_err());
    }
}
