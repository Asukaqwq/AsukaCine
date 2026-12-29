//! OpenAI-Compatible 字幕批量翻译客户端：指数退避、Retry-After、二分拆批与对齐校验（对齐 core/translate/client.go）。

use std::collections::HashMap;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use lp_bus::CmdCtx;
use lp_httpx::Lane;
use lp_httpx::cooldown::parse_retry_after;

use crate::config::{Config, mask_api_key, target_lang_label};

#[derive(Debug, Clone, Serialize)]
pub struct TestResult {
    pub ok: bool,
    pub model: String,
    pub endpoint: String,
    pub latency_ms: i64,
    pub reply: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct BatchItem {
    pub id: i32,
    pub t: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ContextLine {
    pub o: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub t: String,
}

#[derive(Debug, Clone)]
pub struct BatchRequest {
    pub media_title: String,
    pub target_lang: String,
    pub glossary: String,
    pub context: Vec<ContextLine>,
    pub items: Vec<BatchItem>,
}

#[derive(Serialize)]
struct ChatMessage {
    role: &'static str,
    content: String,
}

#[derive(Serialize)]
struct ChatRequest {
    model: String,
    messages: Vec<ChatMessage>,
    temperature: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_tokens: Option<i32>,
}

#[derive(Deserialize)]
struct ChatResponse {
    #[serde(default)]
    model: String,
    #[serde(default)]
    choices: Vec<ChatChoice>,
    #[serde(default)]
    error: Option<ChatErrorObj>,
}

#[derive(Deserialize)]
struct ChatChoice {
    #[serde(default)]
    message: ChatChoiceMessage,
}

#[derive(Deserialize, Default)]
struct ChatChoiceMessage {
    #[serde(default)]
    content: String,
}

#[derive(Deserialize)]
struct ChatErrorObj {
    #[serde(default)]
    message: String,
}

#[derive(Debug, Clone)]
pub enum TranslateError {
    Canceled,
    ApiStatus { status: u16, msg: String },
    Other(String),
}

impl std::fmt::Display for TranslateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TranslateError::Canceled => write!(f, "翻译已取消"),
            TranslateError::ApiStatus { status, msg } => {
                write!(f, "翻译 API 返回 HTTP {status}: {msg}")
            }
            TranslateError::Other(s) => write!(f, "{s}"),
        }
    }
}

impl TranslateError {
    pub fn is_canceled(&self) -> bool {
        matches!(self, TranslateError::Canceled)
    }
}

#[derive(Default, Clone)]
pub struct Client;

impl Client {
    pub fn new() -> Self {
        Self
    }

    pub fn test_connection(&self, ctx: &CmdCtx, cfg: &Config) -> Result<TestResult, TranslateError> {
        let n = cfg.normalized();
        n.validate().map_err(TranslateError::Other)?;
        let t0 = Instant::now();
        let req_body = ChatRequest {
            model: n.model.clone(),
            messages: vec![
                ChatMessage {
                    role: "system",
                    content: "You are a subtitle translator. Reply with only the Chinese translation."
                        .into(),
                },
                ChatMessage {
                    role: "user",
                    content: "Hello, world.".into(),
                },
            ],
            temperature: 0.0,
            max_tokens: Some(24),
        };
        let resp = self.do_chat(ctx, &n, &req_body)?;
        let reply = resp
            .choices
            .first()
            .map(|c| c.message.content.trim().to_string())
            .unwrap_or_default();
        let used_model = if resp.model.is_empty() {
            n.model.clone()
        } else {
            resp.model
        };
        Ok(TestResult {
            ok: true,
            model: used_model,
            endpoint: n.chat_completions_url(),
            latency_ms: t0.elapsed().as_millis() as i64,
            reply,
        })
    }

    /// 翻译一批字幕条目；若返回 JSON 缺项/错位且条数 > 1，自动二分拆批重试，确保逐句对齐。
    pub fn translate_batch(
        &self,
        ctx: &CmdCtx,
        cfg: &Config,
        req: &BatchRequest,
    ) -> Result<HashMap<i32, String>, TranslateError> {
        if req.items.is_empty() {
            return Ok(HashMap::new());
        }
        let n = cfg.normalized();
        n.validate().map_err(TranslateError::Other)?;
        self.translate_with_split(ctx, &n, req)
    }

    fn translate_with_split(
        &self,
        ctx: &CmdCtx,
        cfg: &Config,
        req: &BatchRequest,
    ) -> Result<HashMap<i32, String>, TranslateError> {
        if ctx.is_cancelled() {
            return Err(TranslateError::Canceled);
        }
        match self.call_batch_once(ctx, cfg, req) {
            Ok(got) => Ok(got),
            Err(err) => {
                if err.is_canceled() {
                    return Err(err);
                }
                if let TranslateError::ApiStatus { status, .. } = &err {
                    if matches!(*status, 400 | 401 | 403 | 404) {
                        return Err(err);
                    }
                }
                if req.items.len() > 1 {
                    let mid = req.items.len() / 2;
                    let left_req = BatchRequest {
                        media_title: req.media_title.clone(),
                        target_lang: req.target_lang.clone(),
                        glossary: req.glossary.clone(),
                        context: req.context.clone(),
                        items: req.items[..mid].to_vec(),
                    };
                    let mut left = self.translate_with_split(ctx, cfg, &left_req)?;
                    let right_req = BatchRequest {
                        media_title: req.media_title.clone(),
                        target_lang: req.target_lang.clone(),
                        glossary: req.glossary.clone(),
                        context: append_context(&req.context, &left_req.items, &left, 4),
                        items: req.items[mid..].to_vec(),
                    };
                    let right = self.translate_with_split(ctx, cfg, &right_req)?;
                    left.extend(right);
                    return Ok(left);
                }
                Err(err)
            }
        }
    }

    fn call_batch_once(
        &self,
        ctx: &CmdCtx,
        cfg: &Config,
        req: &BatchRequest,
    ) -> Result<HashMap<i32, String>, TranslateError> {
        let sys_prompt = build_system_prompt(req);
        let user_payload = build_user_payload(req);
        let chat_req = ChatRequest {
            model: cfg.model.clone(),
            messages: vec![
                ChatMessage {
                    role: "system",
                    content: sys_prompt,
                },
                ChatMessage {
                    role: "user",
                    content: user_payload,
                },
            ],
            temperature: 0.2,
            max_tokens: None,
        };
        let resp = self.do_chat(ctx, cfg, &chat_req)?;
        let Some(first) = resp.choices.first() else {
            return Err(TranslateError::Other("模型未返回任何翻译内容".into()));
        };
        parse_batch_reply(first.message.content.trim(), &req.items)
            .map_err(TranslateError::Other)
    }

    fn do_chat(
        &self,
        ctx: &CmdCtx,
        cfg: &Config,
        body: &ChatRequest,
    ) -> Result<ChatResponse, TranslateError> {
        let endpoint = cfg.chat_completions_url();
        let raw_body = serde_json::to_vec(body).map_err(|e| TranslateError::Other(e.to_string()))?;
        let api_key = cfg.api_key.clone();
        const MAX_ATTEMPTS: usize = 4;
        let mut last_err = TranslateError::Other("未知翻译错误".into());

        for attempt in 0..MAX_ATTEMPTS {
            if ctx.is_cancelled() {
                return Err(TranslateError::Canceled);
            }
            let client = lp_httpx::client_for_url(Lane::Api, &endpoint);
            let url = endpoint.clone();
            let payload = raw_body.clone();
            let key = api_key.clone();

            let outcome = lp_httpx::runtime().block_on(async move {
                let mut req = client
                    .post(&url)
                    .header("Content-Type", "application/json")
                    .header("Accept", "application/json")
                    .timeout(Duration::from_secs(90))
                    .body(payload);
                if !key.is_empty() {
                    req = req.header("Authorization", format!("Bearer {key}"));
                }
                let resp = req.send().await.map_err(|e| e.to_string())?;
                let status = resp.status().as_u16();
                let retry_after = resp
                    .headers()
                    .get("retry-after")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("")
                    .to_string();
                let bytes = resp.bytes().await.map_err(|e| format!("读取翻译响应失败: {e}"))?;
                let capped = if bytes.len() > (4 << 20) {
                    bytes[..(4 << 20)].to_vec()
                } else {
                    bytes.to_vec()
                };
                Ok::<(u16, String, Vec<u8>), String>((status, retry_after, capped))
            });

            let (status, retry_after, resp_bytes) = match outcome {
                Ok(v) => v,
                Err(e) => {
                    last_err = TranslateError::Other(sanitize_err(&e, &api_key));
                    if attempt + 1 < MAX_ATTEMPTS {
                        if !sleep_ctx(ctx, backoff_duration(attempt)) {
                            return Err(TranslateError::Canceled);
                        }
                        continue;
                    }
                    return Err(last_err);
                }
            };

            if status == 429 || status >= 500 {
                let msg = extract_api_error(&resp_bytes);
                last_err = TranslateError::ApiStatus { status, msg };
                if attempt + 1 < MAX_ATTEMPTS {
                    let wait = parse_retry_after(&retry_after, backoff_duration(attempt))
                        .min(Duration::from_secs(20));
                    if !sleep_ctx(ctx, wait) {
                        return Err(TranslateError::Canceled);
                    }
                    continue;
                }
                return Err(last_err);
            }

            if !(200..300).contains(&status) {
                return Err(TranslateError::ApiStatus {
                    status,
                    msg: extract_api_error(&resp_bytes),
                });
            }

            let out: ChatResponse = serde_json::from_slice(&resp_bytes)
                .map_err(|e| TranslateError::Other(format!("解析翻译 API 响应失败: {e}")))?;
            if let Some(ref e) = out.error {
                if !e.message.is_empty() {
                    return Err(TranslateError::Other(format!("翻译 API 错误: {}", e.message)));
                }
            }
            return Ok(out);
        }
        Err(last_err)
    }
}

fn append_context(
    base: &[ContextLine],
    items: &[BatchItem],
    trans: &HashMap<i32, String>,
    keep: usize,
) -> Vec<ContextLine> {
    let mut out = base.to_vec();
    for it in items {
        out.push(ContextLine {
            o: it.t.clone(),
            t: trans.get(&it.id).cloned().unwrap_or_default(),
        });
    }
    if out.len() > keep {
        out.drain(0..(out.len() - keep));
    }
    out
}

fn build_system_prompt(req: &BatchRequest) -> String {
    let lang_label = target_lang_label(&req.target_lang);
    let mut b = String::new();
    b.push_str("你是专业影视字幕翻译专家。请将输入的字幕条目精准、自然、口语化地翻译为");
    b.push_str(&lang_label);
    b.push_str("。\n要求：\n");
    b.push_str("1. 严格保持每条字幕的 id 一一对应，禁止合并、拆分、漏翻或增加条目；\n");
    b.push_str("2. 每条译文必须合并为单行简洁口语，禁止在译文中输出换行符 \\n；人名地名保持前后一致；\n");
    b.push_str("3. 如果输入中包含 context 字段，它仅用于衔接语境，不要在结果中输出 context；\n");
    b.push_str(
        r#"4. 仅输出合法 JSON 数组，格式为 [{"id":1,"t":"译文"},...]，禁止输出任何解释或 Markdown 之外的多余文字。"#,
    );
    if !req.media_title.trim().is_empty() {
        b.push_str("\n当前影片信息：");
        b.push_str(req.media_title.trim());
    }
    if !req.glossary.trim().is_empty() {
        b.push_str("\n专有名词术语表（请严格遵守）：\n");
        b.push_str(req.glossary.trim());
    }
    b
}

fn build_user_payload(req: &BatchRequest) -> String {
    let mut obj = serde_json::Map::new();
    obj.insert("items".into(), json!(req.items));
    if !req.context.is_empty() {
        obj.insert("context".into(), json!(req.context));
    }
    Value::Object(obj).to_string()
}

fn backoff_duration(attempt: usize) -> Duration {
    let secs = (1u64 << attempt.min(3)).min(8);
    Duration::from_secs(secs)
}

fn sleep_ctx(ctx: &CmdCtx, d: Duration) -> bool {
    let deadline = Instant::now() + d;
    while Instant::now() < deadline {
        if ctx.is_cancelled() {
            return false;
        }
        let rem = deadline.saturating_duration_since(Instant::now());
        std::thread::sleep(rem.min(Duration::from_millis(100)));
    }
    !ctx.is_cancelled()
}

fn extract_api_error(b: &[u8]) -> String {
    if let Ok(v) = serde_json::from_slice::<Value>(b) {
        if let Some(m) = v
            .get("error")
            .and_then(|e| e.get("message"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return m.to_string();
        }
        if let Some(m) = v
            .get("message")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return m.to_string();
        }
    }
    let s = String::from_utf8_lossy(b).trim().to_string();
    if s.chars().count() > 200 {
        let trunc: String = s.chars().take(200).collect();
        format!("{trunc}...")
    } else {
        s
    }
}

fn sanitize_err(msg: &str, api_key: &str) -> String {
    if api_key.is_empty() {
        msg.to_string()
    } else {
        msg.replace(api_key, &mask_api_key(api_key))
    }
}

fn re_json_code_fence() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?s)```(?:json)?\s*(.*?)\s*```").unwrap())
}

pub fn parse_batch_reply(raw: &str, expected: &[BatchItem]) -> Result<HashMap<i32, String>, String> {
    let mut text = raw.trim().to_string();
    if let Some(caps) = re_json_code_fence().captures(&text) {
        if let Some(m) = caps.get(1) {
            text = m.as_str().trim().to_string();
        }
    }

    let candidate = extract_json_segment(&text);
    let rows_val: Vec<Value> = match serde_json::from_str::<Value>(candidate) {
        Ok(Value::Array(arr)) => arr,
        Ok(Value::Object(map)) => {
            if let Some(Value::Array(arr)) = map.get("items") {
                arr.clone()
            } else if let Some(Value::Array(arr)) = map.get("translations") {
                arr.clone()
            } else {
                return Err("模型返回 JSON 对象中缺少 items/translations 数组".into());
            }
        }
        _ => {
            if expected.len() == 1
                && !text.is_empty()
                && !text.starts_with('{')
                && !text.starts_with('[')
            {
                let mut m = HashMap::new();
                m.insert(expected[0].id, text.trim_matches(['"', '\'']).to_string());
                return Ok(m);
            }
            return Err("模型未返回合法 JSON 译文数组".into());
        }
    };

    let mut got: HashMap<i32, String> = HashMap::with_capacity(rows_val.len());
    for row in rows_val {
        let Some(id) = row.get("id").and_then(parse_any_i32) else {
            continue;
        };
        let val = row
            .get("t")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                row.get("text")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            });
        if let Some(v) = val {
            got.insert(id, v.to_string());
        }
    }

    let missing = expected
        .iter()
        .filter(|it| got.get(&it.id).map(|s| s.trim().is_empty()).unwrap_or(true))
        .count();
    if missing > 0 {
        return Err(format!("译文条数不对齐：缺少 {missing} / {} 条", expected.len()));
    }

    let mut out = HashMap::with_capacity(expected.len());
    for it in expected {
        if let Some(v) = got.get(&it.id) {
            out.insert(it.id, v.clone());
        }
    }
    Ok(out)
}

fn extract_json_segment(s: &str) -> &str {
    let arr_start = s.find('[');
    let arr_end = s.rfind(']');
    let obj_start = s.find('{');
    let obj_end = s.rfind('}');
    if let (Some(as_), Some(ae)) = (arr_start, arr_end) {
        if ae > as_ && obj_start.map(|os| as_ < os).unwrap_or(true) {
            return &s[as_..=ae];
        }
    }
    if let (Some(os), Some(oe)) = (obj_start, obj_end) {
        if oe > os {
            return &s[os..=oe];
        }
    }
    s
}

fn parse_any_i32(v: &Value) -> Option<i32> {
    if let Some(n) = v.as_i64() {
        return Some(n as i32);
    }
    if let Some(f) = v.as_f64() {
        return Some(f as i32);
    }
    if let Some(s) = v.as_str() {
        return s.trim().parse::<i32>().ok();
    }
    None
}
