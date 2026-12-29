//! AI 字幕翻译运行时配置与服务商预设（对齐 core/translate/config.go）。

use serde::{Deserialize, Serialize};

pub const PROVIDER_DEEPSEEK: &str = "deepseek";
pub const PROVIDER_OPENAI: &str = "openai";
pub const PROVIDER_SILICONFLOW: &str = "siliconflow";
pub const PROVIDER_OLLAMA: &str = "ollama";
pub const PROVIDER_CUSTOM: &str = "custom";

pub const LAYOUT_TRANS_TOP: &str = "trans_top";
pub const LAYOUT_TRANS_BOTTOM: &str = "trans_bottom";

pub const MODE_BILINGUAL: &str = "bilingual";
pub const MODE_TARGET_ONLY: &str = "target_only";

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
        id: PROVIDER_DEEPSEEK,
        name: "DeepSeek 官方",
        default_base_url: "https://api.deepseek.com",
        default_model: "deepseek-chat",
        requires_api_key: true,
    },
    ProviderPreset {
        id: PROVIDER_OPENAI,
        name: "OpenAI",
        default_base_url: "https://api.openai.com/v1",
        default_model: "gpt-4o-mini",
        requires_api_key: true,
    },
    ProviderPreset {
        id: PROVIDER_SILICONFLOW,
        name: "硅基流动 (SiliconFlow)",
        default_base_url: "https://api.siliconflow.cn/v1",
        default_model: "Qwen/Qwen2.5-7B-Instruct",
        requires_api_key: true,
    },
    ProviderPreset {
        id: PROVIDER_OLLAMA,
        name: "Ollama（本地免 Key）",
        default_base_url: "http://127.0.0.1:11434/v1",
        default_model: "qwen2.5:7b",
        requires_api_key: false,
    },
    ProviderPreset {
        id: PROVIDER_CUSTOM,
        name: "自定义 OpenAI 兼容",
        default_base_url: "",
        default_model: "",
        requires_api_key: true,
    },
];

pub fn lookup_provider(id: &str) -> &'static ProviderPreset {
    let key = id.trim().to_ascii_lowercase();
    PROVIDER_PRESETS
        .iter()
        .find(|p| p.id == key)
        .unwrap_or(&PROVIDER_PRESETS[PROVIDER_PRESETS.len() - 1])
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    pub provider: String,
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    pub target_lang: String,
    pub style_preset: i32,
    pub layout_order: String,
    pub force_style: bool,
    pub bilingual_mode: String,
    pub concurrency: i32,
    pub glossary: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            provider: PROVIDER_DEEPSEEK.into(),
            base_url: "https://api.deepseek.com".into(),
            api_key: String::new(),
            model: "deepseek-chat".into(),
            target_lang: "zh-CN".into(),
            style_preset: 1,
            layout_order: LAYOUT_TRANS_TOP.into(),
            force_style: false,
            bilingual_mode: MODE_BILINGUAL.into(),
            concurrency: 3,
            glossary: String::new(),
        }
    }
}

impl Config {
    pub fn from_prefs(p: &lp_config::AITranslatePrefs) -> Self {
        Self {
            provider: p.provider.clone(),
            base_url: p.base_url.clone(),
            api_key: p.api_key.clone(),
            model: p.model.clone(),
            target_lang: p.target_lang.clone(),
            style_preset: p.style_preset,
            layout_order: p.layout_order.clone(),
            force_style: p.force_style,
            bilingual_mode: p.bilingual_mode.clone(),
            concurrency: p.concurrency,
            glossary: p.glossary.clone(),
        }
    }

    pub fn normalized(&self) -> Self {
        let mut out = self.clone();
        out.provider = out.provider.trim().to_ascii_lowercase();
        if !matches!(
            out.provider.as_str(),
            PROVIDER_DEEPSEEK | PROVIDER_OPENAI | PROVIDER_SILICONFLOW | PROVIDER_OLLAMA | PROVIDER_CUSTOM
        ) {
            out.provider = PROVIDER_DEEPSEEK.into();
        }
        let preset = lookup_provider(&out.provider);
        out.base_url = out.base_url.trim().trim_end_matches('/').to_string();
        if out.base_url.is_empty() {
            out.base_url = preset.default_base_url.into();
        }
        out.api_key = out.api_key.trim().to_string();
        out.model = out.model.trim().to_string();
        if out.model.is_empty() {
            out.model = preset.default_model.into();
        }
        out.target_lang = normalize_target_lang(&out.target_lang);
        if !(1..=5).contains(&out.style_preset) {
            out.style_preset = 1;
        }
        if out.layout_order != LAYOUT_TRANS_BOTTOM {
            out.layout_order = LAYOUT_TRANS_TOP.into();
        }
        if out.bilingual_mode != MODE_TARGET_ONLY {
            out.bilingual_mode = MODE_BILINGUAL.into();
        }
        if out.concurrency < 1 {
            out.concurrency = 3;
        } else if out.concurrency > 6 {
            out.concurrency = 6;
        }
        out.glossary = out.glossary.trim().to_string();
        out
    }

    pub fn validate(&self) -> Result<(), String> {
        let n = self.normalized();
        if n.base_url.is_empty() {
            return Err("未配置 API Base URL".into());
        }
        if !n.base_url.starts_with("http://") && !n.base_url.starts_with("https://") {
            return Err("API Base URL 必须以 http:// 或 https:// 开头".into());
        }
        if n.model.is_empty() {
            return Err("未配置翻译模型名称".into());
        }
        let preset = lookup_provider(&n.provider);
        if preset.requires_api_key && n.api_key.is_empty() && !is_local_endpoint(&n.base_url) {
            return Err("请先在设置中填写 API Key".into());
        }
        Ok(())
    }

    pub fn chat_completions_url(&self) -> String {
        let mut base = self.base_url.trim().trim_end_matches('/').to_string();
        if base.is_empty() {
            base = lookup_provider(&self.provider).default_base_url.into();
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
}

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

fn is_local_endpoint(u: &str) -> bool {
    let l = u.to_ascii_lowercase();
    l.contains("://127.0.0.1") || l.contains("://localhost") || l.contains("://[::1]")
}

pub fn normalize_target_lang(lang: &str) -> String {
    match lang.trim().to_ascii_lowercase().as_str() {
        "" | "zh" | "zh-cn" | "zh_cn" | "chs" | "zh-hans" | "sc" | "简体中文" => "zh-CN".into(),
        "zh-tw" | "zh_tw" | "zh-hk" | "cht" | "zh-hant" | "tc" | "繁体中文" => "zh-TW".into(),
        "en" | "en-us" | "en-gb" | "eng" | "english" => "en".into(),
        "ja" | "jp" | "jpn" | "japanese" => "ja".into(),
        "ko" | "kr" | "kor" | "korean" => "ko".into(),
        _ => lang.trim().to_string(),
    }
}

pub fn target_lang_label(lang: &str) -> String {
    match normalize_target_lang(lang).as_str() {
        "zh-CN" => "简体中文".into(),
        "zh-TW" => "繁体中文".into(),
        "en" => "English".into(),
        "ja" => "日本語".into(),
        "ko" => "한국어".into(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mask_api_key_handles_unicode_without_panic() {
        assert_eq!(mask_api_key("测试密钥一二三四五六"), "测试密钥****三四五六");
        assert_eq!(mask_api_key("短密钥"), "****");
    }
}
