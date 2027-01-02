//! AI 字幕翻译设置与连通性测试命令（对齐 core/prefs/ai_translate.go）。

use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use lp_bus::{BusError, E_INTERNAL, E_INVALID, E_UPSTREAM};
use lp_config::AITranslatePrefs;

#[derive(Debug, Clone, Serialize)]
pub struct ProviderPreset {
    pub id: &'static str,
    pub name: &'static str,
    pub default_base_url: &'static str,
    pub default_model: &'static str,
    pub requires_api_key: bool,
}

pub const PROVIDER_PRESETS: &[ProviderPreset] = &[
    ProviderPreset {
        id: "deepseek",
        name: "DeepSeek 官方",
        default_base_url: "https://api.deepseek.com",
        default_model: "deepseek-chat",
        requires_api_key: true,
    },
    ProviderPreset {
        id: "openai",
        name: "OpenAI",
        default_base_url: "https://api.openai.com/v1",
        default_model: "gpt-4o-mini",
        requires_api_key: true,
    },
    ProviderPreset {
        id: "siliconflow",
        name: "硅基流动 (SiliconFlow)",
        default_base_url: "https://api.siliconflow.cn/v1",
        default_model: "Qwen/Qwen2.5-7B-Instruct",
        requires_api_key: true,
    },
    ProviderPreset {
        id: "ollama",
        name: "Ollama（本地免 Key）",
        default_base_url: "http://127.0.0.1:11434/v1",
        default_model: "qwen2.5:7b",
        requires_api_key: false,
    },
    ProviderPreset {
        id: "custom",
        name: "自定义 OpenAI 兼容",
        default_base_url: "",
        default_model: "",
        requires_api_key: true,
    },
];

#[derive(Debug, Clone, Serialize)]
pub struct StylePreset {
    pub id: i32,
    pub name: &'static str,
    pub desc: &'static str,
    pub orig_primary: &'static str,
    pub orig_outline: &'static str,
    pub trans_primary: &'static str,
    pub trans_outline: &'static str,
    pub orig_preview_hex: &'static str,
    pub trans_preview_hex: &'static str,
    pub outline_hex: &'static str,
}

pub const STYLE_PRESETS: &[StylePreset] = &[
    StylePreset {
        id: 1,
        name: "欧美剧经典双语",
        desc: "原文黄字黑边 · 译文白字黑边",
        orig_primary: "&H004FD5FF",
        orig_outline: "&H00000000",
        trans_primary: "&H00FFFFFF",
        trans_outline: "&H00000000",
        orig_preview_hex: "#FFD54F",
        trans_preview_hex: "#FFFFFF",
        outline_hex: "#000000",
    },
    StylePreset {
        id: 2,
        name: "日韩剧清新白字",
        desc: "双语纯白填充 · 黑色描边",
        orig_primary: "&H00FFFFFF",
        orig_outline: "&H00000000",
        trans_primary: "&H00FFFFFF",
        trans_outline: "&H00000000",
        orig_preview_hex: "#FFFFFF",
        trans_preview_hex: "#FFFFFF",
        outline_hex: "#000000",
    },
    StylePreset {
        id: 3,
        name: "樱花粉描边白字",
        desc: "白色填充 · 全粉色描边",
        orig_primary: "&H00FFFFFF",
        orig_outline: "&H009D6BFF",
        trans_primary: "&H00FFFFFF",
        trans_outline: "&H009D6BFF",
        orig_preview_hex: "#FFFFFF",
        trans_preview_hex: "#FFFFFF",
        outline_hex: "#FF6B9D",
    },
    StylePreset {
        id: 4,
        name: "自定义样式",
        desc: "自定义字体、字号、间距与填充/描边色",
        orig_primary: "&H004FD5FF",
        orig_outline: "&H00000000",
        trans_primary: "&H00FFFFFF",
        trans_outline: "&H00000000",
        orig_preview_hex: "#FFD54F",
        trans_preview_hex: "#FFFFFF",
        outline_hex: "#000000",
    },
];

pub fn mask_api_key(k: &str) -> String {
    let k = k.trim();
    if k.is_empty() {
        return String::new();
    }
    let chars: Vec<char> = k.chars().collect();
    if chars.len() <= 8 {
        return "****".into();
    }
    let head: String = chars[..4].iter().collect();
    let tail: String = chars[chars.len() - 4..].iter().collect();
    format!("{head}****{tail}")
}

#[derive(Serialize)]
pub struct AiTranslateSettings {
    pub provider: String,
    pub base_url: String,
    pub api_key: String,
    pub api_key_masked: String,
    pub has_api_key: bool,
    pub model: String,
    pub target_lang: String,
    pub style_preset: i32,
    pub layout_order: String,
    pub force_style: bool,
    pub bilingual_mode: String,
    pub concurrency: i32,
    pub glossary: String,
    pub custom_orig_font: String,
    pub custom_trans_font: String,
    pub custom_orig_size: i32,
    pub custom_trans_size: i32,
    pub custom_line_gap: i32,
    pub custom_orig_color: String,
    pub custom_orig_outline: String,
    pub custom_trans_color: String,
    pub custom_trans_outline: String,
    pub presets: &'static [ProviderPreset],
    pub styles: &'static [StylePreset],
}

fn ai_settings_from(a: AITranslatePrefs) -> AiTranslateSettings {
    let c = a.clamped();
    let masked = mask_api_key(&c.api_key);
    let has_key = !c.api_key.is_empty();
    AiTranslateSettings {
        provider: c.provider,
        base_url: c.base_url,
        api_key: c.api_key,
        api_key_masked: masked,
        has_api_key: has_key,
        model: c.model,
        target_lang: c.target_lang,
        style_preset: c.style_preset,
        layout_order: c.layout_order,
        force_style: c.force_style,
        bilingual_mode: c.bilingual_mode,
        concurrency: c.concurrency,
        glossary: c.glossary,
        custom_orig_font: c.custom_orig_font,
        custom_trans_font: c.custom_trans_font,
        custom_orig_size: c.custom_orig_size,
        custom_trans_size: c.custom_trans_size,
        custom_line_gap: c.custom_line_gap,
        custom_orig_color: c.custom_orig_color,
        custom_orig_outline: c.custom_orig_outline,
        custom_trans_color: c.custom_trans_color,
        custom_trans_outline: c.custom_trans_outline,
        presets: PROVIDER_PRESETS,
        styles: STYLE_PRESETS,
    }
}

fn chat_completions_url(provider: &str, base_url: &str) -> String {
    let mut base = base_url.trim().trim_end_matches('/').to_string();
    if base.is_empty() {
        base = PROVIDER_PRESETS
            .iter()
            .find(|p| p.id == provider)
            .map(|p| p.default_base_url)
            .unwrap_or("")
            .to_string();
    }
    let lower = base.to_ascii_lowercase();
    if lower.ends_with("/chat/completions") {
        return base;
    }
    if lower.ends_with("/v1")
        || lower.contains("/v1/")
        || lower.contains("api.deepseek.com")
    {
        format!("{base}/chat/completions")
    } else {
        format!("{base}/v1/chat/completions")
    }
}

fn is_local_endpoint(u: &str) -> bool {
    let l = u.to_ascii_lowercase();
    l.contains("://127.0.0.1") || l.contains("://localhost") || l.contains("://[::1]")
}

#[derive(Serialize)]
struct TestResult {
    ok: bool,
    model: String,
    endpoint: String,
    latency_ms: i64,
    reply: String,
}

fn test_ai_connection(cfg: AITranslatePrefs) -> Result<TestResult, String> {
    let n = cfg.clamped();
    if n.base_url.is_empty() {
        return Err("未配置 API Base URL".into());
    }
    if !(n.base_url.starts_with("http://") || n.base_url.starts_with("https://")) {
        return Err("API Base URL 必须以 http:// 或 https:// 开头".into());
    }
    if n.model.is_empty() {
        return Err("未配置翻译模型名称".into());
    }
    let req_key = PROVIDER_PRESETS
        .iter()
        .find(|p| p.id == n.provider)
        .map(|p| p.requires_api_key)
        .unwrap_or(true);
    if req_key && n.api_key.is_empty() && !is_local_endpoint(&n.base_url) {
        return Err("请先在设置中填写 API Key".into());
    }

    let endpoint = chat_completions_url(&n.provider, &n.base_url);
    let client = lp_httpx::client_for_url(lp_httpx::Lane::Api, &endpoint);
    let body = json!({
        "model": n.model,
        "messages": [
            {"role": "system", "content": "You are a subtitle translator. Reply with only the Chinese translation."},
            {"role": "user", "content": "Hello, world."},
        ],
        "temperature": 0,
        "max_tokens": 24,
    });
    let api_key = n.api_key.clone();
    let model = n.model.clone();
    let ep_clone = endpoint.clone();

    #[derive(Deserialize)]
    struct ChatResp {
        #[serde(default)]
        model: String,
        #[serde(default)]
        choices: Vec<ChatChoice>,
        #[serde(default)]
        error: Option<ChatErr>,
    }
    #[derive(Deserialize)]
    struct ChatChoice {
        #[serde(default)]
        message: ChatMsg,
    }
    #[derive(Deserialize, Default)]
    struct ChatMsg {
        #[serde(default)]
        content: String,
    }
    #[derive(Deserialize)]
    struct ChatErr {
        #[serde(default)]
        message: String,
    }

    lp_httpx::runtime().block_on(async move {
        let t0 = Instant::now();
        let mut req = client
            .post(&ep_clone)
            .timeout(Duration::from_secs(30))
            .header("Content-Type", "application/json")
            .json(&body);
        if !api_key.is_empty() {
            req = req.header("Authorization", format!("Bearer {api_key}"));
        }
        let resp = req
            .send()
            .await
            .map_err(|e| format!("请求失败: {e}"))?;
        let status = resp.status().as_u16();
        let text = resp.text().await.unwrap_or_default();
        let parsed = serde_json::from_str::<ChatResp>(&text).ok();
        if !(200..300).contains(&status) {
            let msg = parsed
                .and_then(|r| r.error)
                .map(|e| e.message)
                .filter(|m| !m.is_empty())
                .unwrap_or_else(|| text.chars().take(200).collect());
            return Err(format!("HTTP {status}: {msg}"));
        }
        let r = parsed.ok_or_else(|| "响应 JSON 解析失败".to_string())?;
        let reply = r
            .choices
            .first()
            .map(|c| c.message.content.trim().to_string())
            .unwrap_or_default();
        let used_model = if r.model.is_empty() { model } else { r.model };
        Ok(TestResult {
            ok: true,
            model: used_model,
            endpoint: ep_clone,
            latency_ms: t0.elapsed().as_millis() as i64,
            reply,
        })
    })
}

pub(crate) fn register_ai_translate_commands() {
    lp_bus::register("prefs.getAiTranslate", |_ctx, _seq, _a| {
        let p = lp_config::current().prefs_of();
        Ok(serde_json::to_value(ai_settings_from(p.ai_translate_of())).unwrap())
    });

    lp_bus::register("prefs.setAiTranslate", |_ctx, _seq, a| {
        let clamped = lp_config::try_update_prefs(false, |_, p| {
            let mut cur = p.ai_translate_of();

            if let Some(v) = a.get("provider").and_then(Value::as_str) {
                let pv = v.trim().to_ascii_lowercase();
                match pv.as_str() {
                    "deepseek" | "openai" | "siliconflow" | "ollama" | "custom" => {
                        cur.provider = pv
                    }
                    _ => return Err(BusError::new(E_INVALID, format!("未知的翻译服务商: {v}"))),
                }
            }
            if let Some(v) = a.get("base_url").and_then(Value::as_str) {
                cur.base_url = v.trim().trim_end_matches('/').to_string();
            }
            if let Some(v) = a.get("api_key").and_then(Value::as_str) {
                cur.api_key = v.trim().to_string();
            }
            if let Some(v) = a.get("model").and_then(Value::as_str) {
                cur.model = v.trim().to_string();
            }
            if let Some(v) = a.get("target_lang").and_then(Value::as_str) {
                cur.target_lang = v.trim().to_string();
            }
            if let Some(v) = a.get("style_preset").and_then(Value::as_f64) {
                let n = v as i32;
                if !(1..=4).contains(&n) {
                    return Err(BusError::new(E_INVALID, "字幕样式编号只支持 1~4"));
                }
                cur.style_preset = n;
            }
            if let Some(v) = a.get("layout_order").and_then(Value::as_str) {
                let lo = v.trim();
                if lo != "trans_bottom" && lo != "trans_top" {
                    return Err(BusError::new(
                        E_INVALID,
                        "排布方案只支持 trans_bottom / trans_top",
                    ));
                }
                cur.layout_order = lo.to_string();
            }
            if let Some(v) = a.get("force_style").and_then(Value::as_bool) {
                cur.force_style = v;
            }
            if let Some(v) = a.get("bilingual_mode").and_then(Value::as_str) {
                let bm = v.trim();
                if bm != "bilingual" && bm != "target_only" {
                    return Err(BusError::new(
                        E_INVALID,
                        "双语模式只支持 bilingual / target_only",
                    ));
                }
                cur.bilingual_mode = bm.to_string();
            }
            if let Some(v) = a.get("concurrency").and_then(Value::as_f64) {
                let n = v as i32;
                if !(1..=6).contains(&n) {
                    return Err(BusError::new(E_INVALID, "并发数只支持 1~6"));
                }
                cur.concurrency = n;
            }
            if let Some(v) = a.get("glossary").and_then(Value::as_str) {
                cur.glossary = v.trim().to_string();
            }
            if let Some(v) = a.get("custom_orig_font").and_then(Value::as_str) {
                cur.custom_orig_font = v.trim().to_string();
            }
            if let Some(v) = a.get("custom_trans_font").and_then(Value::as_str) {
                cur.custom_trans_font = v.trim().to_string();
            }
            if let Some(v) = a.get("custom_orig_size").and_then(Value::as_f64) {
                cur.custom_orig_size = v as i32;
            }
            if let Some(v) = a.get("custom_trans_size").and_then(Value::as_f64) {
                cur.custom_trans_size = v as i32;
            }
            if let Some(v) = a.get("custom_line_gap").and_then(Value::as_f64) {
                cur.custom_line_gap = v as i32;
            }
            if let Some(v) = a.get("custom_orig_color").and_then(Value::as_str) {
                cur.custom_orig_color = v.trim().to_string();
            }
            if let Some(v) = a.get("custom_orig_outline").and_then(Value::as_str) {
                cur.custom_orig_outline = v.trim().to_string();
            }
            if let Some(v) = a.get("custom_trans_color").and_then(Value::as_str) {
                cur.custom_trans_color = v.trim().to_string();
            }
            if let Some(v) = a.get("custom_trans_outline").and_then(Value::as_str) {
                cur.custom_trans_outline = v.trim().to_string();
            }

            let clamped = cur.clamped();
            p.ai_translate = Some(clamped.clone());
            Ok(clamped)
        })
        .map_err(|e| BusError::new(E_INTERNAL, format!("配置保存失败: {e}")))??;
        Ok(serde_json::to_value(ai_settings_from(clamped)).unwrap())
    });

    lp_bus::register("prefs.testAiTranslate", |_ctx, _seq, a| {
        let mut cfg = lp_config::current().prefs_of().ai_translate_of();
        if let Some(v) = a.get("provider").and_then(Value::as_str) {
            if !v.trim().is_empty() {
                cfg.provider = v.trim().to_string();
            }
        }
        if let Some(v) = a.get("base_url").and_then(Value::as_str) {
            if !v.trim().is_empty() {
                cfg.base_url = v.trim().to_string();
            }
        }
        if let Some(v) = a.get("api_key").and_then(Value::as_str) {
            cfg.api_key = v.trim().to_string();
        }
        if let Some(v) = a.get("model").and_then(Value::as_str) {
            if !v.trim().is_empty() {
                cfg.model = v.trim().to_string();
            }
        }
        let res = test_ai_connection(cfg).map_err(|e| BusError::new(E_UPSTREAM, e))?;
        Ok(serde_json::to_value(res).unwrap())
    });
}
