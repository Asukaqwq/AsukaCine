//! 本地弹幕文件解析（B 站 XML / 弹弹Play JSON，对齐 core/danmaku/local.go）。

use serde_json::Value;

use crate::client::parse_comment;
use crate::filter::unescape_xml;
use crate::types::Comment;

const LOCAL_SOURCE: &str = "local";
const WHITE: i32 = 16_777_215;

fn normalize_mode(m: i32) -> i32 {
    match m {
        4 => 4,
        5 => 5,
        _ => 1,
    }
}

pub fn parse_local(content: &str) -> Result<Vec<Comment>, String> {
    let trimmed = content.trim();
    if trimmed.is_empty() {
        return Err("弹幕文件为空".into());
    }
    match trimmed.as_bytes()[0] {
        b'<' => parse_xml(content),
        b'{' | b'[' => parse_json(content),
        _ => Err("无法识别的弹幕文件格式(支持 xml / json)".into()),
    }
}

fn attr_p(attrs: &str) -> &str {
    let Some(i) = attrs.find("p=\"") else {
        return "";
    };
    let rest = &attrs[i + 3..];
    rest.find('"').map(|j| &rest[..j]).unwrap_or("")
}

fn parse_xml(content: &str) -> Result<Vec<Comment>, String> {
    let mut out = Vec::new();
    let mut cur = content;
    while let Some(at) = cur.find("<d ") {
        let after = &cur[at..];
        let Some(gt) = after.find('>') else { break };
        let attrs = &after[2..gt];
        let rest = &after[gt + 1..];
        if attrs.trim_end_matches([' ', '\t']).ends_with('/') {
            cur = rest;
            continue;
        }
        let Some(end) = rest.find("</d>") else { break };
        let body = &rest[..end];
        cur = &rest[end + 4..];

        let text = unescape_xml(body).trim().to_string();
        if text.is_empty() {
            continue;
        }
        let p: Vec<&str> = attr_p(attrs).split(',').map(str::trim).collect();
        let get = |idx: usize| p.get(idx).copied().unwrap_or("");
        let Ok(t) = get(0).parse::<f64>() else {
            continue;
        };
        let mode = get(1).parse::<i32>().map(normalize_mode).unwrap_or(1);
        let color = get(3).parse::<i32>().unwrap_or(WHITE);
        let user_id = {
            let u = get(6);
            if u.is_empty() { None } else { Some(u.to_string()) }
        };
        out.push(Comment {
            time: t,
            text,
            mode,
            color,
            source: LOCAL_SOURCE.into(),
            cid: None,
            user_id,
            count: 1,
        });
    }
    if out.is_empty() {
        return Err("XML 里没找到弹幕(<d> 节点为空)".into());
    }
    Ok(out)
}

fn parse_json(content: &str) -> Result<Vec<Comment>, String> {
    let val: Value = serde_json::from_str(content).map_err(|_| "JSON 解析失败".to_string())?;
    let arr = if let Some(a) = val.as_array() {
        Some(a)
    } else if let Some(obj) = val.as_object() {
        obj.get("comments")
            .and_then(Value::as_array)
            .or_else(|| obj.get("data").and_then(Value::as_array))
    } else {
        None
    };
    let Some(arr) = arr else {
        return Err("JSON 里没找到弹幕数组(comments / data / 裸数组)".into());
    };
    let mut out = Vec::new();
    for item in arr {
        let Some(m) = item.as_object() else { continue };
        let mut c = parse_comment(m, LOCAL_SOURCE);
        if c.text.trim().is_empty() {
            continue;
        }
        c.mode = normalize_mode(c.mode);
        out.push(c);
    }
    if out.is_empty() {
        return Err("JSON 里的弹幕数组是空的".into());
    }
    Ok(out)
}
