//! Emby HTTP 错误分类（对齐 core/emby/httperr.go）。

#[derive(Debug, Clone)]
pub enum EmbyError {
    Status {
        status: u16,
        what: String,
        message: String,
    },
    Network(String),
    Parse(String),
    Forbidden(String),
    Other(String),
}

impl EmbyError {
    pub fn status_err(status: u16, what: impl Into<String>) -> Self {
        Self::Status {
            status,
            what: what.into(),
            message: String::new(),
        }
    }

    pub fn status_msg(status: u16, what: impl Into<String>, message: impl Into<String>) -> Self {
        Self::Status {
            status,
            what: what.into(),
            message: message.into(),
        }
    }

    pub fn status_code(&self) -> u16 {
        match self {
            Self::Status { status, .. } => *status,
            Self::Forbidden(_) => 403,
            _ => 0,
        }
    }
}

impl std::fmt::Display for EmbyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Status {
                status,
                what,
                message,
            } => {
                if !message.is_empty() {
                    return f.write_str(message);
                }
                match *status {
                    401 => write!(f, "{what}失败:服务器说凭据不对(HTTP 401)"),
                    403 => write!(f, "{what}失败:服务器拒绝了这个请求(HTTP 403)"),
                    404 => write!(
                        f,
                        "{what}失败:这个地址上没有 Emby 接口(HTTP 404),检查一下服务器地址"
                    ),
                    429 => write!(f, "服务器请求过于频繁（HTTP 429 限流），请稍后重试"),
                    code => write!(f, "{what}失败:服务器返回 HTTP {code}"),
                }
            }
            Self::Network(s) | Self::Parse(s) | Self::Forbidden(s) | Self::Other(s) => {
                f.write_str(s)
            }
        }
    }
}

impl std::error::Error for EmbyError {}
