//! 补帧运行时包下载、SHA-256 校验、多线程分段拉取与 zip 解包（对齐 core/interp/runtime.go）。

#[cfg(windows)]
use std::fs::OpenOptions;
#[cfg(windows)]
use std::io::{Read, Seek, SeekFrom};
#[cfg(windows)]
use std::sync::Arc;
#[cfg(windows)]
use std::sync::atomic::{AtomicI64, Ordering};
#[cfg(windows)]
use std::time::Duration;
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

pub const RUNTIME_VERSION: &str = "1";
const RUNTIME_URL: &str = "https://github.com/zzzwannasleep/LinPlayer/releases/download/interp-runtime-1/linplayer-interp-runtime-win-x64-1.zip";
const RUNTIME_SHA256: &str = "a10b4934010f0d3a9d8bfd2a09354983166c3dc584e750bbfe9dcad9f0ce627d";
pub const RUNTIME_SIZE: i64 = 66_295_617;

pub fn dir() -> PathBuf {
    lp_paths::interp_dir().join(format!("runtime-{RUNTIME_VERSION}"))
}

fn ready_mark() -> PathBuf {
    dir().join(".ready")
}

pub fn installed() -> bool {
    ready_mark().is_file()
}

pub fn install<F>(on_progress: F) -> Result<(), String>
where
    F: Fn(i64, i64) + Send + Sync,
{
    if installed() {
        return Ok(());
    }
    let d = dir();
    let _ = fs::remove_dir_all(&d);
    if let Err(e) = fetch_into(RUNTIME_URL, RUNTIME_SHA256, &d, &on_progress) {
        let _ = fs::remove_dir_all(&d);
        return Err(e);
    }
    fs::write(ready_mark(), RUNTIME_VERSION).map_err(|e| format!("写完成标记失败: {e}"))?;
    #[cfg(windows)]
    crate::windows_impl::sync_bundled_frayxel();
    Ok(())
}

fn fetch_into<F: Fn(i64, i64)>(url: &str, want_sha: &str, dst: &Path, on_progress: &F) -> Result<(), String> {
    fs::create_dir_all(lp_paths::interp_dir()).map_err(|e| format!("建补帧组件目录失败: {e}"))?;
    let name = url.rsplit('/').next().unwrap_or("runtime.zip");
    let tmp = lp_paths::interp_dir().join(format!("{name}.part"));
    let res = (|| {
        let sum = download(url, &tmp, on_progress)?;
        if !sum.eq_ignore_ascii_case(want_sha) {
            return Err(format!(
                "补帧组件校验失败(sha256 {sum}),可能下载被篡改或中断,请重试"
            ));
        }
        unzip(&tmp, dst)
    })();
    let _ = fs::remove_file(&tmp);
    res
}

fn download<F: Fn(i64, i64)>(url: &str, out: &Path, on_progress: &F) -> Result<String, String> {
    let u = url.to_string();
    let out_p = out.to_path_buf();
    let client = lp_httpx::client_for_url(lp_httpx::Lane::Api, &u);
    lp_httpx::runtime().block_on(async move {
        let mut resp = client
            .get(&u)
            .send()
            .await
            .map_err(|e| format!("下载补帧组件失败: {e}"))?;
        if resp.status().as_u16() != 200 {
            return Err(format!("下载补帧组件失败: HTTP {}", resp.status().as_u16()));
        }
        let total = resp.content_length().map(|v| v as i64).unwrap_or(-1);
        let mut f = File::create(&out_p).map_err(|e| format!("建临时文件失败: {e}"))?;
        let mut hasher = Sha256::new();
        let mut done: i64 = 0;
        while let Some(chunk) = resp
            .chunk()
            .await
            .map_err(|e| format!("下载补帧组件中断: {e}"))?
        {
            f.write_all(&chunk)
                .map_err(|e| format!("写入临时文件失败: {e}"))?;
            hasher.update(&chunk);
            done += chunk.len() as i64;
            on_progress(done, total);
        }
        Ok(hex::encode(hasher.finalize()))
    })
}

#[cfg(windows)]
pub(crate) fn download_ranged<F>(
    url: &str,
    out: &Path,
    off: i64,
    size: i64,
    on_progress: Arc<F>,
) -> Result<(), String>
where
    F: Fn(i64) + Send + Sync + 'static,
{
    const PARTS: i64 = 16;
    {
        let f = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .open(out)
            .map_err(|e| format!("建下载文件失败: {e}"))?;
        if f.metadata().map(|m| m.len() as i64).unwrap_or(0) < off + size {
            f.set_len((off + size) as u64).map_err(|e| {
                format!(
                    "磁盘空间不够放下载文件(要 {} MB): {e}",
                    (off + size) >> 20
                )
            })?;
        }
    }

    let done = Arc::new(AtomicI64::new(0));
    let part = (size + PARTS - 1) / PARTS;
    let url_s = url.to_string();
    let out_p = out.to_path_buf();

    lp_httpx::runtime().block_on(async move {
        let mut handles = Vec::new();
        for i in 0..PARTS {
            let from = i * part;
            let to = ((i + 1) * part).min(size) - 1;
            if from > to {
                continue;
            }
            let u = url_s.clone();
            let p = out_p.clone();
            let d = Arc::clone(&done);
            let cb = Arc::clone(&on_progress);
            handles.push(tokio::spawn(async move {
                fetch_range(&u, &p, off, from, to, d, cb).await
            }));
        }
        let mut first_err = None;
        for h in handles {
            match h.await {
                Ok(Ok(())) => {}
                Ok(Err(e)) => {
                    if first_err.is_none() {
                        first_err = Some(e);
                    }
                }
                Err(e) => {
                    if first_err.is_none() {
                        first_err = Some(e.to_string());
                    }
                }
            }
        }
        if let Some(e) = first_err {
            Err(e)
        } else {
            Ok(())
        }
    })
}

#[cfg(windows)]
async fn fetch_range<F: Fn(i64) + Send + Sync>(
    url: &str,
    out: &Path,
    off: i64,
    from: i64,
    to: i64,
    done: Arc<AtomicI64>,
    on_progress: Arc<F>,
) -> Result<(), String> {
    let client = lp_httpx::client_for_url(lp_httpx::Lane::Api, url);
    let mut pos = from;
    let mut last_err = String::new();
    for attempt in 0..10 {
        if pos > to {
            break;
        }
        if attempt > 0 {
            tokio::time::sleep(Duration::from_secs(attempt as u64)).await;
        }
        let resp = match client
            .get(url)
            .header("Range", format!("bytes={pos}-{to}"))
            .send()
            .await
        {
            Ok(r) => r,
            Err(e) => {
                last_err = e.to_string();
                continue;
            }
        };
        if resp.status().as_u16() != 206 {
            last_err = format!("HTTP {}", resp.status().as_u16());
            continue;
        }
        let mut resp = resp;
        let out_path = out.to_path_buf();
        let file = tokio::task::spawn_blocking(move || -> Result<fs::File, String> {
            let mut f = OpenOptions::new()
                .write(true)
                .open(&out_path)
                .map_err(|e| format!("写入失败: {e}"))?;
            f.seek(SeekFrom::Start((off + pos) as u64))
                .map_err(|e| format!("写入定位失败: {e}"))?;
            Ok(f)
        })
        .await
        .map_err(|e| format!("写入任务失败: {e}"))??;
        let file = Arc::new(std::sync::Mutex::new(file));
        const FLUSH_BYTES: usize = 256 * 1024;
        let mut buf = Vec::with_capacity(FLUSH_BYTES * 2);
        while pos <= to {
            match resp.chunk().await {
                Ok(Some(chunk)) => {
                    let remain = (to - pos + 1) as usize;
                    let take = chunk.len().min(remain);
                    buf.extend_from_slice(&chunk[..take]);
                    pos += take as i64;
                    let total_done = done.fetch_add(take as i64, Ordering::Relaxed) + take as i64;
                    if buf.len() >= FLUSH_BYTES {
                        let to_write = std::mem::replace(&mut buf, Vec::with_capacity(FLUSH_BYTES * 2));
                        let f = Arc::clone(&file);
                        tokio::task::spawn_blocking(move || {
                            let mut g = f.lock().unwrap_or_else(|e| e.into_inner());
                            g.write_all(&to_write).map_err(|e| format!("写入失败: {e}"))
                        })
                        .await
                        .map_err(|e| format!("写入任务失败: {e}"))??;
                        on_progress(total_done);
                    }
                }
                Ok(None) => break,
                Err(e) => {
                    last_err = e.to_string();
                    break;
                }
            }
        }
        if !buf.is_empty() {
            let f = Arc::clone(&file);
            tokio::task::spawn_blocking(move || {
                let mut g = f.lock().unwrap_or_else(|e| e.into_inner());
                g.write_all(&buf).map_err(|e| format!("写入失败: {e}"))
            })
            .await
            .map_err(|e| format!("写入任务失败: {e}"))??;
            on_progress(done.load(Ordering::Relaxed));
        }
    }
    if pos <= to {
        Err(format!("下载中断(重试 10 次仍失败): {last_err}"))
    } else {
        Ok(())
    }
}

#[cfg(windows)]
pub(crate) fn sha256_range(path: &Path, off: i64, size: i64) -> Result<String, String> {
    let mut f = File::open(path).map_err(|e| e.to_string())?;
    f.seek(SeekFrom::Start(off as u64))
        .map_err(|e| e.to_string())?;
    let mut limited = f.take(size as u64);
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = limited
            .read(&mut buf)
            .map_err(|e| format!("校验下载文件失败: {e}"))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

fn unzip(src: &Path, dst_dir: &Path) -> Result<(), String> {
    let f = File::open(src).map_err(|e| format!("解包补帧组件失败: {e}"))?;
    let mut archive = zip::ZipArchive::new(f).map_err(|e| format!("解包补帧组件失败: {e}"))?;
    fs::create_dir_all(dst_dir).map_err(|e| format!("解包补帧组件失败: {e}"))?;
    for i in 0..archive.len() {
        let mut entry = archive
            .by_index(i)
            .map_err(|e| format!("解包补帧组件失败: {e}"))?;
        let Some(rel) = entry.enclosed_name() else {
            return Err(format!("补帧组件包里有非法路径:{}", entry.name()));
        };
        let dst = dst_dir.join(rel);
        if entry.is_dir() {
            fs::create_dir_all(&dst).map_err(|e| format!("解包补帧组件失败: {e}"))?;
            continue;
        }
        if let Some(parent) = dst.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("解包补帧组件失败: {e}"))?;
        }
        let mut out = File::create(&dst).map_err(|e| format!("解包补帧组件失败: {e}"))?;
        io::copy(&mut entry, &mut out).map_err(|e| format!("解包补帧组件失败: {e}"))?;
    }
    Ok(())
}
