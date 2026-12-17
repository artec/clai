//! DSH web 宿主的 HTTP 动作面（D-1 §3.1）：`POST /api/<method>` 线上
//! 信封（client-request / server-response）+ `/api/respond` 回填。
//!
//! 载体纪律（research §5/§10.1）：`content-type: application/json`
//! （否则 415）；loopback `Host` 天然过 authority 闸；**业务错误恒
//! HTTP 200**（`ok:false` 是错误路径）；rpcId 回显校验。调用方在
//! worker 线程上执行（UI 永不阻塞），默认 30s 超时（参考客户端同款）。

use serde_json::{Value, json};
use std::time::Duration;

/// 一次 API 调用的失败（信封错误或载体错误，统一呈现）。
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct DshApiError {
    pub(crate) code: String,
    pub(crate) message: String,
}

impl std::fmt::Display for DshApiError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}: {}", self.code, self.message)
    }
}

#[derive(Clone)]
pub(crate) struct DshClient {
    agent: ureq::Agent,
    base: String,
    /// DV-9/S1（research §2）：Typert 宿主的浏览器会话 cookie
    /// （`dsh-auth-*`，launch token 换发）。None = 旧世代宿主/未鉴权。
    cookie: Option<String>,
}

impl DshClient {
    pub(super) fn get_json<T: serde::de::DeserializeOwned>(
        &self,
        endpoint: &str,
        query: &[(&str, &str)],
    ) -> Result<T, DshApiError> {
        let url = format!("{}/api/{endpoint}", self.base);
        let mut request = self.agent.get(url).query_pairs(query.iter().copied());
        if let Some(cookie) = &self.cookie {
            request = request.header("Cookie", cookie);
        }
        let response = request.call().map_err(|error| DshApiError {
            code: "transport".into(),
            message: error.to_string(),
        })?;
        let status = response.status().as_u16();
        if status != 200 {
            return Err(DshApiError {
                code: format!("http-{status}"),
                message: format!("{endpoint} returned HTTP {status}"),
            });
        }
        let text = super::budget::read_string_capped(
            response.into_body().into_reader(),
            super::budget::HTTP_BODY_CAP,
            endpoint,
        )
        .map_err(|message| DshApiError {
            code: "transport".into(),
            message,
        })?;
        serde_json::from_str(&text).map_err(|error| DshApiError {
            code: "protocol".into(),
            message: error.to_string(),
        })
    }
    fn agent(timeout: Duration, connect: Duration) -> ureq::Agent {
        // 连接池禁用（CI 2026-09-10 病历）：ureq 默认池化 keep-alive
        // 连接，而宿主随时可能关掉空闲连接（测试假宿主一回包即关；
        // 真实网关也有空闲超时）——复用一条已被对端关闭的连接时
        // POST 直接传输失败，且本客户端无重试层兜底（那次 CI 红就是
        // rename 静默丢失）。DSH 调用是任务粒度、走 loopback，每次
        // 调用新建连接的成本可忽略；不复用 = 该竞态结构性不存在。
        ureq::Agent::config_builder()
            .http_status_as_error(false)
            .max_redirects(0)
            .max_idle_connections(0)
            .max_idle_connections_per_host(0)
            .timeout_global(Some(timeout))
            .timeout_connect(Some(connect))
            .build()
            .new_agent()
    }

    pub(crate) fn new(port: u16) -> Self {
        Self {
            agent: Self::agent(Duration::from_secs(30), Duration::from_secs(3)),
            base: format!("http://127.0.0.1:{port}"),
            cookie: None,
        }
    }

    pub(super) fn with_timeout(&self, timeout: Duration) -> Self {
        Self {
            agent: Self::agent(timeout, Duration::from_secs(3)),
            ..self.clone()
        }
    }

    /// 附带会话 cookie 的形态（`exchange_token` 的产物）。
    pub(crate) fn with_cookie(mut self, cookie: &str) -> Self {
        self.cookie = Some(cookie.to_owned());
        self
    }

    #[cfg(test)]
    /// `host.describe`（普通超时面；探测/就绪走 [`Self::probe_describe`]）。
    #[allow(dead_code)]
    pub(crate) fn describe(&self) -> Result<Value, DshApiError> {
        self.call_wire("host.describe", json!({}))
    }

    /// 探测变体：连接/全局超时压到 1s——指纹探测高频重试的形态。
    pub(crate) fn probe_describe(&self, port: u16) -> Result<Value, DshApiError> {
        let mut client = Self::new(port);
        client.agent = Self::agent(Duration::from_secs(1), Duration::from_secs(1));
        client.call_wire("host.describe", json!({}))
    }

    pub(crate) fn probe_gateway(&self) -> Result<Value, DshApiError> {
        self.clone().short_probe(GATEWAY_PROBE)
    }

    fn short_probe(mut self, endpoint: &str) -> Result<Value, DshApiError> {
        self.agent = Self::agent(Duration::from_secs(1), Duration::from_secs(1));
        self.call(endpoint, json!({}))
    }

    /// 一次一元调用：信封包装 → POST → 信封解包。
    pub(crate) fn call(&self, method: &str, payload: Value) -> Result<Value, DshApiError> {
        self.call_wire(method, json!({"args": payload}))
    }

    fn call_wire(&self, method: &str, payload: Value) -> Result<Value, DshApiError> {
        let rpc_id = uuid::Uuid::new_v4().to_string();
        let body = json!({
            "type": "client-request",
            "rpcId": rpc_id,
            "method": method,
            "payload": payload,
        });
        let mut request = self
            .agent
            .post(format!("{}/api/{method}", self.base))
            .header("Content-Type", "application/json");
        if let Some(cookie) = &self.cookie {
            request = request.header("Cookie", cookie);
        }
        let response = request
            .send(&body.to_string())
            .map_err(|error| DshApiError {
                code: "transport".to_owned(),
                message: error.to_string(),
            })?;
        // DV-9/S1：载体层状态码如实上报（401=需鉴权、403=信任栅、
        // 404=端点无 owner——Typert 探测依赖 401 形状；旧宿主恒 200
        // 不受影响）。
        let status = response.status().as_u16();
        if status != 200 {
            return Err(DshApiError {
                code: format!("http-{status}"),
                message: format!("carrier rejected the call with HTTP {status}"),
            });
        }
        // FIX-2/CA-02：body 有界读取（时间上限不是字节上限）。
        let text = crate::dsh::budget::read_string_capped(
            response.into_body().into_reader(),
            crate::dsh::budget::HTTP_BODY_CAP,
            "the response body",
        )
        .map_err(|message| DshApiError {
            code: "transport".to_owned(),
            message,
        })?;
        let value: Value = serde_json::from_str(&text).map_err(|error| DshApiError {
            code: "protocol".to_owned(),
            message: format!("the response is not JSON: {error}"),
        })?;
        decode_server_response(&rpc_id, &value)
    }

    /// 第四象限回填：应答一条可应答帧（审批/问答）。返回 `accepted`。
    #[cfg(test)]
    pub(crate) fn respond(&self, rpc_id: &str, result: Value) -> Result<bool, DshApiError> {
        let body = json!({
            "type": "client-response",
            "rpcId": rpc_id,
            "result": result,
        });
        let mut request = self
            .agent
            .post(format!("{}/api/respond", self.base))
            .header("Content-Type", "application/json");
        if let Some(cookie) = &self.cookie {
            request = request.header("Cookie", cookie);
        }
        let response = request
            .send(&body.to_string())
            .map_err(|error| DshApiError {
                code: "transport".to_owned(),
                message: error.to_string(),
            })?;
        // F-A/F-3（S2 审计）：回执路径同 call 的载体状态码上报。
        let status = response.status().as_u16();
        if status != 200 {
            return Err(DshApiError {
                code: format!("http-{status}"),
                message: format!("carrier rejected the respond with HTTP {status}"),
            });
        }
        // FIX-2/CA-02：回执 body 同帽有界。
        let text = crate::dsh::budget::read_string_capped(
            response.into_body().into_reader(),
            crate::dsh::budget::HTTP_BODY_CAP,
            "the respond receipt",
        )
        .map_err(|message| DshApiError {
            code: "transport".to_owned(),
            message,
        })?;
        let value: Value = serde_json::from_str(&text).map_err(|error| DshApiError {
            code: "protocol".to_owned(),
            message: format!("the respond receipt is not JSON: {error}"),
        })?;
        decode_server_response(rpc_id, &value).and_then(|accepted| {
            accepted
                .get("accepted")
                .and_then(Value::as_bool)
                .ok_or_else(|| DshApiError {
                    code: "protocol".to_owned(),
                    message: "respond receipt lacks `accepted`".to_owned(),
                })
        })
    }
}

/// DV-9/S1：launch token → 会话 cookie 的交换（research §2）。
/// `GET /?token=<t>` 禁重定向，读 `Set-Cookie: dsh-auth-<hash>=<value>`
/// 并拼回 `name=value`。loopback `Host` 过信任栅；此请求本身免 cookie。
pub(crate) fn exchange_token(port: u16, token: &str) -> Result<String, DshApiError> {
    let agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(5)))
        .timeout_connect(Some(Duration::from_secs(3)))
        .max_redirects(0)
        .build()
        .new_agent();
    let response = agent
        .get(format!("http://127.0.0.1:{port}/"))
        .query("token", token)
        .call()
        .map_err(|error| DshApiError {
            code: "transport".to_owned(),
            message: format!("token exchange failed: {error}"),
        })?;
    // 期望 303 + Set-Cookie；其他状态（含 401 token 不匹配）如实上报。
    let status = response.status().as_u16();
    let set_cookie = response
        .headers()
        .get("Set-Cookie")
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    if status != 303 {
        return Err(DshApiError {
            code: format!("http-{status}"),
            message: format!(
                "token exchange expected 303, got {status}{}",
                if set_cookie.is_some() {
                    " (with cookie)"
                } else {
                    ""
                }
            ),
        });
    }
    let raw = set_cookie.ok_or_else(|| DshApiError {
        code: "protocol".to_owned(),
        message: "token exchange redirect lacks Set-Cookie".to_owned(),
    })?;
    // 取 `name=value` 至首个 `;`（属性段丢弃）；只认 dsh-auth- 前缀。
    let pair = raw.split(';').next().unwrap_or_default().trim();
    pair.strip_prefix("dsh-auth-")
        .map(|_| pair.to_owned())
        .ok_or_else(|| DshApiError {
            code: "protocol".to_owned(),
            message: format!("unexpected Set-Cookie shape: {raw}"),
        })
}

// DSH 0.3.0-rc.2 removed session/canOpenWorkspacePath. Use the read-only
// catalog shared with 0.2.2-rc.5 for both discovery and authenticated probes.
const GATEWAY_PROBE: &str = "permissionPresets/catalog";

pub(crate) fn probe_typert(client: &DshClient) -> Result<(), DshApiError> {
    client.call(GATEWAY_PROBE, json!({})).map(|_| ())
}

/// 信封解包：rpcId 回显校验 + `ok:false` → 错误。
pub(crate) fn decode_server_response(
    expected_rpc_id: &str,
    value: &Value,
) -> Result<Value, DshApiError> {
    let kind = value.get("type").and_then(Value::as_str);
    if kind != Some("server-response") {
        return Err(DshApiError {
            code: "protocol".to_owned(),
            message: format!("unexpected envelope type {kind:?}"),
        });
    }
    let echoed = value.get("rpcId").and_then(Value::as_str);
    if echoed != Some(expected_rpc_id) {
        return Err(DshApiError {
            code: "protocol".to_owned(),
            message: format!("rpcId mismatch: sent {expected_rpc_id}, got {echoed:?}"),
        });
    }
    let result = value.get("result").cloned().unwrap_or(Value::Null);
    if result.get("ok").and_then(Value::as_bool) == Some(true) {
        Ok(result.get("value").cloned().unwrap_or(Value::Null))
    } else {
        let error = result.get("error").cloned().unwrap_or(Value::Null);
        Err(DshApiError {
            code: error
                .get("code")
                .and_then(Value::as_str)
                .unwrap_or("unknown")
                .to_owned(),
            message: error
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("the host returned ok:false without an error")
                .to_owned(),
        })
    }
}

/// describe 应答的 DSH 指纹判定（INV-D2/INV-D7）：形状 + version。
/// 非 DSH 服务答不出这个形状。rc.5 不再把这种应答当成可连接宿主。
pub(crate) fn looks_like_dsh(describe: &Value) -> bool {
    describe
        .get("version")
        .and_then(Value::as_str)
        .is_some_and(|version| !version.is_empty())
        && describe.get("cwd").map(Value::is_string).unwrap_or(false)
        && describe
            .get("attachedSessions")
            .and_then(Value::as_u64)
            .is_some()
        && describe.get("home").map(Value::is_string).unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// CI 2026-09-10 判别腿：DSH 客户端必须禁用连接池。池化的
    /// keep-alive 连接随时可能已被宿主关闭（假宿主一回包即关；真实
    /// 网关有空闲超时），复用即 POST 传输失败，而本客户端无重试层
    /// ——那次 CI 红就是 rename 静默丢失。行为级竞态窗口无法确定性
    /// 复现，故在配置层钉死：删 `new`/`probe_describe` 里的
    /// `max_idle_connections(0)` 本测试红。
    #[test]
    fn dsh_client_never_pools_connections() {
        let client = DshClient::new(0);
        assert_eq!(
            client.agent.config().max_idle_connections(),
            0,
            "the pool must hold no idle connections (reuse of a host-closed \
             connection has no retry to absorb it)"
        );
        assert_eq!(
            client.agent.config().max_idle_connections_per_host(),
            0,
            "no per-host idle connections either"
        );
    }

    #[test]
    fn envelope_decode_accepts_value_and_surfaces_business_errors() {
        let ok = json!({
            "type": "server-response",
            "rpcId": "r1",
            "result": {"ok": true, "value": {"sessionId": "s"}}
        });
        assert_eq!(
            decode_server_response("r1", &ok).unwrap(),
            json!({"sessionId": "s"})
        );
        let err = json!({
            "type": "server-response",
            "rpcId": "r1",
            "result": {"ok": false, "error": {"code": "session-not-found", "message": "nope"}}
        });
        let error = decode_server_response("r1", &err).unwrap_err();
        assert_eq!(error.code, "session-not-found");
        assert_eq!(error.message, "nope");
        // rpcId 回显不匹配 → 协议错误。
        assert!(decode_server_response("r2", &ok).is_err());
    }

    #[test]
    fn fingerprint_shape_is_required() {
        let real = json!({
            "version": "0.1.1-rc.2", "cwd": "/p", "attachedSessions": 1,
            "home": "/h", "canOpenPath": true
        });
        assert!(looks_like_dsh(&real));
        // 异形：常见静态服务/随机 JSON 都过不了。
        assert!(!looks_like_dsh(&json!({"version": 1})));
        assert!(!looks_like_dsh(&json!({"hello": "world"})));
        assert!(!looks_like_dsh(&json!(null)));
    }

    // ─── DV-9/S1：launch token 交换 + cookie 注入 + 载体状态形状 ──────

    /// Typert 宿主的最小 HTTP 面（research §1/§2）：`GET /?token=` 换
    /// cookie；`/api/*` 无 cookie 401、带 cookie 200 + server-response
    ///（信封回显真实 rpcId）。providers monitor 慢服务测试同款手写
    /// TcpListener 模式。
    fn spawn_typert_host(token: &'static str) -> u16 {
        use std::io::{Read as _, Write as _};
        use std::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind typert host");
        let port = listener.local_addr().expect("addr").port();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                std::thread::spawn(move || {
                    // 读到头终结符 + Content-Length 体完（一次 read 可能
                    // 只到部分请求）。
                    let mut buffer = Vec::new();
                    let mut chunk = [0u8; 4096];
                    loop {
                        let head_text = String::from_utf8_lossy(&buffer).into_owned();
                        if let Some(header_end) = head_text.find("\r\n\r\n") {
                            let body_have = buffer.len() - header_end - 4;
                            // ureq 实发小写 `content-length:`——大小写不敏感匹配
                            //（CI 上请求常分段到达，漏配会让 want=0 提前
                            // break、body 缺失，rpcId 回退 "x"）。
                            let want = head_text
                                .lines()
                                .find_map(|line| {
                                    if line.to_ascii_lowercase().starts_with("content-length:") {
                                        line.split_once(':').and_then(|(_, value)| {
                                            value.trim().parse::<usize>().ok()
                                        })
                                    } else {
                                        None
                                    }
                                })
                                .unwrap_or(0);
                            if body_have >= want {
                                break;
                            }
                        }
                        match stream.read(&mut chunk) {
                            Ok(0) | Err(_) => break,
                            Ok(n) => buffer.extend_from_slice(&chunk[..n]),
                        }
                        if buffer.len() > 65536 {
                            break;
                        }
                    }
                    let head = String::from_utf8_lossy(&buffer).into_owned();
                    if head.starts_with("GET /") {
                        let ok = head.contains(&format!("token={token}"));
                        let response = if ok {
                            "HTTP/1.1 303 See Other\r\nLocation: /\r\nSet-Cookie: dsh-auth-hashed=v1.payload.sig; Path=/; HttpOnly\r\nContent-Length: 0\r\n\r\n"
                        } else {
                            "HTTP/1.1 401 Unauthorized\r\nContent-Type: text/plain\r\nContent-Length: 12\r\n\r\nunauthorized"
                        };
                        let _ = stream.write_all(response.as_bytes());
                        let _ = stream.flush();
                        return;
                    }
                    // ureq 实发小写 `cookie:`——HTTP 头大小写不敏感。
                    let authed = head.to_ascii_lowercase().contains("cookie: dsh-auth-");
                    if !head.starts_with("POST /api/") {
                        let _ = stream
                            .write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n");
                        return;
                    }
                    // 回显请求信封里的 rpcId，保持真实宿主语义。
                    let rpc_id = head
                        .split_once("\r\n\r\n")
                        .and_then(|(_, body)| body.split_once("\"rpcId\":\""))
                        .and_then(|(_, rest)| rest.split('"').next().map(str::to_owned))
                        .unwrap_or_else(|| "x".to_owned());
                    let response = if authed {
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n\r\n{{\"type\":\"server-response\",\"rpcId\":\"{rpc_id}\",\"result\":{{\"ok\":true,\"value\":true}}}}"
                        )
                    } else {
                        "HTTP/1.1 401 Unauthorized\r\nContent-Type: text/plain\r\nContent-Length: 12\r\n\r\nunauthorized".to_owned()
                    };
                    let _ = stream.write_all(response.as_bytes());
                    let _ = stream.flush();
                });
            }
        });
        port
    }

    /// DV-9/S1 判别：token 交换读出 cookie；无 cookie 的 /api 调用收到
    /// `http-401`（Typert 探测依赖的载体形状）；cookie 注入后单发过
    /// 信封解包拿到值。删除 cookie 注入或状态码上报即红。
    #[test]
    fn token_exchange_mints_a_cookie_that_carries_api_calls() {
        let port = spawn_typert_host("good-token");

        let bad = exchange_token(port, "wrong-token").expect_err("bad token must not mint");
        assert_eq!(bad.code, "http-401", "bad token surfaces the 401 shape");

        let cookie = exchange_token(port, "good-token").expect("good token mints");
        assert_eq!(cookie, "dsh-auth-hashed=v1.payload.sig");

        let bare = DshClient::new(port);
        let unauthorized = bare
            .call("permissionPresets/catalog", json!({}))
            .expect_err("cookie required");
        assert_eq!(unauthorized.code, "http-401");

        let authed = bare.with_cookie(&cookie);
        let value = authed
            .call("permissionPresets/catalog", json!({}))
            .expect("the cookie carries the call through the envelope");
        assert_eq!(value, json!(true));
    }
}
