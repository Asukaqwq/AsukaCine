//! 夸克网盘扫码登录（256px 二维码 PNG Base64 + 轮询换票，对齐 core/source/quark/qr.go）。

use std::io::Cursor;
use std::time::Duration;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use image::{GrayImage, ImageFormat, Luma};
use qrcode::{Color, EcLevel, QrCode};
use reqwest::redirect;
use serde::Serialize;
use serde_json::Value;

use crate::quark::{
    DEFAULT_REFERER, DEFAULT_UA, QuarkBackend, apply_quark_headers, extract_set_cookies,
    merge_cookie_headers,
};
use crate::types::SourceError;

const QR_CLIENT_ID: &str = "532";
const QR_VERSION: &str = "1.2";

#[derive(Debug, Clone, Serialize)]
pub struct QRSession {
    pub token: String,
    pub request_id: String,
    pub qr_url: String,
    pub qr_png_base64: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct QRPollResult {
    pub state: String,
    pub message: String,
    #[serde(skip)]
    pub cookie: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub nickname: String,
}

fn new_uuid_v4() -> String {
    let mut b = [0u8; 16];
    for x in &mut b {
        *x = fastrand::u8(..);
    }
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7], b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]
    )
}

pub fn render_qr_png_base64(text: &str, target_px: u32) -> Result<String, SourceError> {
    let code = QrCode::with_error_correction_level(text.as_bytes(), EcLevel::M)
        .map_err(|e| SourceError::msg(format!("生成二维码图片失败: {e}")))?;
    let w = code.width() as u32;
    let quiet = 4u32;
    let modules = w + quiet * 2;
    let scale = (target_px / modules).max(1);
    let img_dim = modules * scale;
    let mut img = GrayImage::from_pixel(img_dim, img_dim, Luma([255u8]));
    for y in 0..w {
        for x in 0..w {
            if code[(x as usize, y as usize)] == Color::Dark {
                let px0 = (x + quiet) * scale;
                let py0 = (y + quiet) * scale;
                for dy in 0..scale {
                    for dx in 0..scale {
                        img.put_pixel(px0 + dx, py0 + dy, Luma([0u8]));
                    }
                }
            }
        }
    }
    let mut buf = Cursor::new(Vec::new());
    img.write_to(&mut buf, ImageFormat::Png)
        .map_err(|e| SourceError::msg(format!("生成二维码图片失败: {e}")))?;
    Ok(STANDARD.encode(buf.into_inner()))
}

impl QuarkBackend {
    pub fn qr_start(&self) -> Result<QRSession, SourceError> {
        let req_id = new_uuid_v4();
        let u = format!(
            "{}/cas/ajax/getTokenForQrcodeLogin?client_id={QR_CLIENT_ID}&v={QR_VERSION}&request_id={req_id}",
            self.uop_base
        );
        let body = lp_httpx::runtime().block_on(async move {
            let client = lp_httpx::client_for_url(lp_httpx::Lane::Api, &u);
            let resp = client
                .get(&u)
                .timeout(Duration::from_secs(15))
                .header("User-Agent", DEFAULT_UA)
                .header("Referer", DEFAULT_REFERER)
                .header("Accept", "application/json, text/plain, */*")
                .send()
                .await
                .map_err(|e| SourceError::msg(format!("请求夸克二维码失败: {e}")))?;
            resp.bytes()
                .await
                .map(|b| b.to_vec())
                .map_err(|e| SourceError::msg(format!("读取夸克二维码响应失败: {e}")))
        })?;

        let j: Value = serde_json::from_slice(&body)
            .map_err(|e| SourceError::msg(format!("解析夸克二维码响应失败: {e}")))?;
        let status = j["status"].as_i64().unwrap_or(0);
        let token = j["data"]["members"]["token"]
            .as_str()
            .unwrap_or("")
            .trim()
            .to_string();
        if status != 2_000_000 || token.is_empty() {
            let msg = j["message"].as_str().unwrap_or("").trim();
            let detail = if msg.is_empty() {
                format!("status={status}")
            } else {
                msg.to_string()
            };
            return Err(SourceError::msg(format!("获取夸克登录二维码失败: {detail}")));
        }

        let enc_tok: String = url::form_urlencoded::byte_serialize(token.as_bytes()).collect();
        let qr_url = format!(
            "https://su.quark.cn/4_eMHBJ?token={enc_tok}&client_id={QR_CLIENT_ID}&ssb=weblogin&uc_param_str=&uc_biz_str=S%3Acustom%7CC%3Atitlebar_fix"
        );
        let qr_png_base64 = render_qr_png_base64(&qr_url, 256)?;
        Ok(QRSession {
            token,
            request_id: req_id,
            qr_url,
            qr_png_base64,
        })
    }

    pub fn qr_poll(&self, token: &str, request_id: &str) -> Result<QRPollResult, SourceError> {
        let token = token.trim();
        let request_id = request_id.trim();
        if token.is_empty() || request_id.is_empty() {
            return Err(SourceError::msg("缺少扫码会话参数"));
        }
        let mut ser = url::form_urlencoded::Serializer::new(String::new());
        ser.append_pair("client_id", QR_CLIENT_ID)
            .append_pair("v", QR_VERSION)
            .append_pair("request_id", request_id)
            .append_pair("token", token);
        let u = format!(
            "{}/cas/ajax/getServiceTicketByQrcodeToken?{}",
            self.uop_base,
            ser.finish()
        );
        let body = lp_httpx::runtime().block_on(async move {
            let client = lp_httpx::client_for_url(lp_httpx::Lane::Api, &u);
            let resp = client
                .get(&u)
                .timeout(Duration::from_secs(15))
                .header("User-Agent", DEFAULT_UA)
                .header("Referer", DEFAULT_REFERER)
                .header("Accept", "application/json, text/plain, */*")
                .send()
                .await
                .map_err(|e| SourceError::msg(format!("轮询夸克扫码状态失败: {e}")))?;
            resp.bytes()
                .await
                .map(|b| b.to_vec())
                .map_err(|e| SourceError::msg(format!("读取扫码状态响应失败: {e}")))
        })?;

        let j: Value = serde_json::from_slice(&body)
            .map_err(|e| SourceError::msg(format!("解析扫码状态失败: {e}")))?;
        let status = j["status"].as_i64().unwrap_or(0);
        let msg = j["message"].as_str().unwrap_or("").trim();
        match status {
            50_004_001 => Ok(QRPollResult {
                state: "waiting".into(),
                message: "请使用夸克 App 扫描二维码".into(),
                cookie: String::new(),
                nickname: String::new(),
            }),
            50_004_002 => Ok(QRPollResult {
                state: "expired".into(),
                message: "二维码已过期，请点击刷新".into(),
                cookie: String::new(),
                nickname: String::new(),
            }),
            50_004_003 => Ok(QRPollResult {
                state: "scanned".into(),
                message: "已扫码，请在夸克 App 上确认登录".into(),
                cookie: String::new(),
                nickname: String::new(),
            }),
            2_000_000 => {
                let st = j["data"]["members"]["service_ticket"]
                    .as_str()
                    .unwrap_or("")
                    .trim();
                if st.is_empty() {
                    return Err(SourceError::msg("扫码成功但未返回登录票据"));
                }
                let (cookie, nickname) = self.exchange_service_ticket(st)?;
                Ok(QRPollResult {
                    state: "confirmed".into(),
                    message: "扫码登录成功".into(),
                    cookie,
                    nickname,
                })
            }
            _ => {
                if msg.contains("确认") || msg.contains("扫描") {
                    return Ok(QRPollResult {
                        state: "scanned".into(),
                        message: msg.to_string(),
                        cookie: String::new(),
                        nickname: String::new(),
                    });
                }
                if msg.contains("过期") || msg.contains("失效") {
                    return Ok(QRPollResult {
                        state: "expired".into(),
                        message: msg.to_string(),
                        cookie: String::new(),
                        nickname: String::new(),
                    });
                }
                let fallback = if msg.is_empty() {
                    format!("扫码状态异常 (status={status})")
                } else {
                    msg.to_string()
                };
                Ok(QRPollResult {
                    state: "waiting".into(),
                    message: fallback,
                    cookie: String::new(),
                    nickname: String::new(),
                })
            }
        }
    }

    fn exchange_service_ticket(&self, st: &str) -> Result<(String, String), SourceError> {
        let enc_st: String = url::form_urlencoded::byte_serialize(st.as_bytes()).collect();
        let mut cur_url = format!("{}/account/info?st={enc_st}&lw=scan", self.pan_base);
        let cfg_url = format!("{}/config?pr=ucpro&fr=pc&uc_param_str=", self.api_base);

        lp_httpx::runtime().block_on(async move {
            let client = reqwest::Client::builder()
                .redirect(redirect::Policy::none())
                .timeout(Duration::from_secs(20))
                .build()
                .map_err(|e| SourceError::msg(e.to_string()))?;

            let mut merged = String::new();
            let mut body_bytes = Vec::new();
            for _ in 0..10 {
                let resp = apply_quark_headers(client.get(&cur_url), &merged)
                    .send()
                    .await
                    .map_err(|e| SourceError::msg(format!("兑换夸克会话失败: {e}")))?;
                let scs = extract_set_cookies(resp.headers());
                let (m, ch) = merge_cookie_headers(&merged, &scs);
                if ch {
                    merged = m;
                }
                let code = resp.status().as_u16();
                if (300..400).contains(&code) {
                    if let Some(loc) = resp.headers().get("location").and_then(|v| v.to_str().ok())
                    {
                        if let Ok(base) = url::Url::parse(&cur_url) {
                            if let Ok(next) = base.join(loc) {
                                cur_url = next.to_string();
                                continue;
                            }
                        }
                    }
                }
                body_bytes = resp.bytes().await.unwrap_or_default().to_vec();
                break;
            }

            let nickname = serde_json::from_slice::<Value>(&body_bytes)
                .ok()
                .and_then(|v| v["data"]["nickname"].as_str().map(|s| s.trim().to_string()))
                .unwrap_or_default();

            if let Ok(r2) = apply_quark_headers(client.get(&cfg_url), &merged)
                .send()
                .await
            {
                let sc2 = extract_set_cookies(r2.headers());
                let (m2, ch2) = merge_cookie_headers(&merged, &sc2);
                if ch2 {
                    merged = m2;
                }
            }

            if merged.trim().is_empty() {
                return Err(SourceError::auth(
                    "扫码已确认但未获取到有效 Cookie，请重试或改用粘贴 Cookie",
                ));
            }
            Ok((merged, nickname))
        })
    }
}
