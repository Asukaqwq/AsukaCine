//! 账号模块轻量 Emby 探测/登录/登出/线路同步客户端（对齐 core/emby/account.go & server.go）。

use std::sync::OnceLock;
use std::time::Duration;

use regex::Regex;
use serde::{Deserialize, Serialize};
use url::Url;

pub const CLIENT_NAME: &str = "LinPlayer";

#[derive(Debug, Clone)]
pub enum EmbyErr {
    Status { status: u16, what: String },
    Other(String),
}

impl EmbyErr {
    pub fn status(&self) -> u16 {
        match self {
            Self::Status { status, .. } => *status,
            Self::Other(_) => 0,
        }
    }
}

impl std::fmt::Display for EmbyErr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Status { status, what } => write!(f, "{what}失败: HTTP {status}"),
            Self::Other(s) => f.write_str(s),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ServerInfo {
    pub name: String,
    pub version: String,
    pub id: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LoginResult {
    pub server: String,
    pub token: String,
    pub user_id: String,
    pub user_name: String,
    pub primary_image_tag: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ExtDomain {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub url: String,
}

#[derive(Debug, Clone)]
pub struct Session {
    pub server: String,
    pub token: String,
    pub user_id: String,
    pub device_id: String,
}

fn device_name() -> String {
    for k in ["COMPUTERNAME", "HOSTNAME"] {
        if let Ok(v) = std::env::var(k) {
            if !v.trim().is_empty() {
                return lp_httpx::encode_header_param(&v, "PC");
            }
        }
    }
    "PC".to_string()
}

pub fn norm_server(server: &str) -> Result<String, String> {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"(?i)^(https?):/*").unwrap());

    let mut s = server.trim();
    let mut scheme = String::new();
    while let Some(c) = re.captures(s) {
        scheme = c[1].to_ascii_lowercase();
        s = &s[c[0].len()..];
    }
    let s = s.trim_end_matches('/');
    if s.is_empty() {
        return Err("没填服务器地址".into());
    }
    if scheme.is_empty() {
        scheme = "http".to_string();
    }
    let out = format!("{scheme}://{s}");
    let u = Url::parse(&out).map_err(|_| format!("服务器地址看不懂:{server}"))?;
    if u.host_str().unwrap_or("").is_empty() {
        return Err(format!("服务器地址看不懂:{server}"));
    }
    Ok(out)
}

#[derive(Clone)]
pub struct EmbyLiteClient {
    version: String,
}

impl EmbyLiteClient {
    pub fn new(version: impl Into<String>) -> Self {
        Self {
            version: version.into(),
        }
    }

    fn auth_header(&self, device_id: &str) -> String {
        let dev = device_name();
        let did = lp_httpx::encode_header_param(device_id, "linplayer");
        let ver = lp_httpx::encode_header_param(&self.version, "0.0.0");
        format!(
            r#"MediaBrowser Client="{CLIENT_NAME}", Device="{dev}", DeviceId="{did}", Version="{ver}""#
        )
    }

    pub fn probe_server(&self, server: &str) -> Result<ServerInfo, EmbyErr> {
        let base = norm_server(server).map_err(EmbyErr::Other)?;
        let url = format!("{base}/System/Info/Public");
        let auth = self.auth_header("linplayer-probe");
        let client = lp_httpx::client_for_url(lp_httpx::Lane::Emby, &base);
        lp_httpx::runtime().block_on(async move {
            let resp = client
                .get(&url)
                .timeout(Duration::from_secs(12))
                .header("X-Emby-Authorization", auth)
                .header("User-Agent", lp_httpx::ua())
                .send()
                .await
                .map_err(|e| EmbyErr::Other(format!("网络错误: {e}")))?;
            let status = resp.status().as_u16();
            if !(200..300).contains(&status) {
                return Err(EmbyErr::Status {
                    status,
                    what: "请求".into(),
                });
            }
            let j: serde_json::Value = resp
                .json()
                .await
                .map_err(|e| EmbyErr::Other(format!("解析失败: {e}")))?;
            Ok(ServerInfo {
                name: j["ServerName"].as_str().unwrap_or_default().to_string(),
                version: j["Version"].as_str().unwrap_or_default().to_string(),
                id: j["Id"].as_str().unwrap_or_default().to_string(),
            })
        })
    }

    pub fn probe_name(&self, server: &str) -> String {
        self.probe_server(server)
            .map(|i| i.name)
            .unwrap_or_default()
    }

    pub fn login(
        &self,
        server: &str,
        username: &str,
        password: &str,
        device_id: &str,
    ) -> Result<(Session, LoginResult), EmbyErr> {
        let base = norm_server(server).map_err(EmbyErr::Other)?;
        let url = format!("{base}/Users/AuthenticateByName");
        let auth = self.auth_header(device_id);
        let client = lp_httpx::client_for_url(lp_httpx::Lane::Emby, &base);
        let payload = serde_json::json!({ "Username": username, "Pw": password });
        let dev = device_id.to_string();

        #[derive(Deserialize)]
        struct AuthResp {
            #[serde(rename = "AccessToken", default)]
            access_token: String,
            #[serde(rename = "User", default)]
            user: AuthUser,
        }
        #[derive(Deserialize, Default)]
        struct AuthUser {
            #[serde(rename = "Id", default)]
            id: String,
            #[serde(rename = "Name", default)]
            name: String,
            #[serde(rename = "PrimaryImageTag", default)]
            primary_image_tag: Option<String>,
        }

        lp_httpx::runtime().block_on(async move {
            let resp = client
                .post(&url)
                .timeout(Duration::from_secs(15))
                .header("X-Emby-Authorization", auth)
                .header("User-Agent", lp_httpx::ua())
                .json(&payload)
                .send()
                .await
                .map_err(|e| EmbyErr::Other(format!("网络错误: {e}")))?;
            let status = resp.status().as_u16();
            if !(200..300).contains(&status) {
                return Err(EmbyErr::Status {
                    status,
                    what: "登录".into(),
                });
            }
            let auth_r: AuthResp = resp
                .json()
                .await
                .map_err(|e| EmbyErr::Other(format!("解析失败: {e}")))?;
            let sess = Session {
                server: base.clone(),
                token: auth_r.access_token.clone(),
                user_id: auth_r.user.id.clone(),
                device_id: dev,
            };
            let res = LoginResult {
                server: base,
                token: auth_r.access_token,
                user_id: auth_r.user.id,
                user_name: auth_r.user.name,
                primary_image_tag: auth_r.user.primary_image_tag,
            };
            Ok((sess, res))
        })
    }

    pub fn logout(&self, s: &Session) {
        let url = format!("{}/Sessions/Logout", s.server);
        let auth = self.auth_header(&s.device_id);
        let token = s.token.clone();
        let client = lp_httpx::client_for_url(lp_httpx::Lane::Emby, &s.server);
        let _ = lp_httpx::runtime().block_on(async move {
            let _ = client
                .post(&url)
                .timeout(Duration::from_secs(6))
                .header("X-Emby-Token", token)
                .header("X-Emby-Authorization", auth)
                .header("User-Agent", lp_httpx::ua())
                .send()
                .await;
        });
    }

    pub fn ext_domains(&self, s: &Session) -> Result<Vec<ExtDomain>, String> {
        let base = norm_server(&s.server)?;
        let origin = base.strip_suffix("/emby").unwrap_or(&base);
        let url = format!("{origin}/emby/System/Ext/ServerDomains");
        let auth = self.auth_header(&s.device_id);
        let token = s.token.clone();
        let client = lp_httpx::client_for_url(lp_httpx::Lane::Emby, &s.server);

        #[derive(Deserialize)]
        struct ExtResp {
            #[serde(default)]
            data: Vec<ExtDomain>,
            #[serde(default)]
            ok: bool,
        }

        lp_httpx::runtime().block_on(async move {
            let resp = match client
                .get(&url)
                .timeout(Duration::from_secs(10))
                .header("X-Emby-Token", token)
                .header("X-Emby-Authorization", auth)
                .header("User-Agent", lp_httpx::ua())
                .send()
                .await
            {
                Ok(r) => r,
                Err(_) => return Ok(Vec::new()),
            };
            let status = resp.status().as_u16();
            if status == 401 {
                return Err("线路服务拒绝了登录凭据(token 可能已失效),请重新登录".into());
            }
            if !(200..300).contains(&status) {
                return Ok(Vec::new());
            }
            let Ok(parsed) = resp.json::<ExtResp>().await else {
                return Ok(Vec::new());
            };
            if !parsed.ok {
                return Ok(Vec::new());
            }
            let mut out = Vec::new();
            for d in parsed.data {
                let u = d.url.trim();
                if !(u.starts_with("http://") || u.starts_with("https://")) {
                    continue;
                }
                if Url::parse(u).is_err() {
                    continue;
                }
                out.push(d);
            }
            Ok(out)
        })
    }
}
