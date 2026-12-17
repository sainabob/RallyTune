//! 自动更新：查询 GitHub Releases、WinHTTP 下载、SHA-256 校验、自替换重启。
//! 零第三方依赖：只使用 std + 系统自带 winhttp.dll / bcrypt.dll。

use crate::json;
use std::ffi::c_void;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::ptr;

pub const CURRENT_VERSION: &str = env!("CARGO_PKG_VERSION");
pub const RELEASES_URL: &str = "https://api.github.com/repos/sainabob/RallyTune/releases/latest";
/// 自动检查更新的最小间隔（秒）
pub const AUTO_CHECK_INTERVAL_SECS: u64 = 12 * 3600;
/// 旧版发布页的独立安装包资源名（v0.2.1 及以前，作为回退兼容）
pub const ASSET_EXE: &str = "RallyTune.exe";
pub const ASSET_SHA: &str = "RallyTune.exe.sha256";

/// 新版发布资产命名与 zip 保持一致：`RallyTune-v0.3.0-windows-x64.exe` / `.exe.sha256`
fn is_versioned_exe_asset(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.starts_with("rallytune-v")
        && lower.ends_with("-windows-x64.exe")
        && !lower.ends_with(".sha256")
}

/// 去掉 `.sha256` 后缀后是版本化 exe 资产
fn is_versioned_sha_asset(name: &str) -> bool {
    match name.strip_suffix(".sha256") {
        Some(base) => is_versioned_exe_asset(base),
        None => false,
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ReleaseInfo {
    /// 规范化版本号，如 "0.2.0"
    pub version: String,
    /// 原始 tag，如 "v0.2.0"
    pub tag: String,
    pub notes: String,
    pub exe_url: Option<String>,
    pub sha_url: Option<String>,
    pub html_url: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum CheckOutcome {
    Newer(ReleaseInfo),
    /// 已是最新版本（附带当前版本号）
    UpToDate(String),
}

// ======================== 版本比较 / 响应解析 ========================

/// 解析 "v0.2.0" / "0.2.0-beta.1" 之类版本号为核心三段数字
pub fn parse_version(v: &str) -> Option<(u64, u64, u64)> {
    let s = v.trim().trim_start_matches(['v', 'V']);
    let core = s.split(['-', '+']).next().unwrap_or(s);
    let mut nums = [0u64; 3];
    let mut n = 0usize;
    for seg in core.split('.') {
        if n >= 3 {
            break;
        }
        let digits: String = seg.chars().take_while(|c| c.is_ascii_digit()).collect();
        if digits.is_empty() {
            return None;
        }
        nums[n] = digits.parse().ok()?;
        n += 1;
    }
    if n == 0 {
        None
    } else {
        Some((nums[0], nums[1], nums[2]))
    }
}

pub fn is_newer(latest: &str, current: &str) -> bool {
    match (parse_version(latest), parse_version(current)) {
        (Some(a), Some(b)) => a > b,
        _ => false,
    }
}

/// 从 GitHub `releases/latest` 响应中提取更新信息
pub fn select_release(json_text: &str) -> Result<CheckOutcome, String> {
    let root = json::parse(json_text).map_err(|e| format!("解析版本信息失败：{}", e))?;
    if let Some(msg) = root.get("message").and_then(|v| v.as_str()) {
        // GitHub API 错误响应：{"message": "Not Found", ...}
        return Err(format!("GitHub API 返回错误：{}", msg));
    }
    let tag = root
        .get("tag_name")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "版本信息缺少 tag_name".to_string())?;
    let (maj, min, pat) = parse_version(tag).ok_or_else(|| format!("无法解析版本号：{}", tag))?;
    let version = format!("{}.{}.{}", maj, min, pat);

    if !is_newer(&version, CURRENT_VERSION) {
        return Ok(CheckOutcome::UpToDate(CURRENT_VERSION.to_string()));
    }

    let notes = root
        .get("body")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let html_url = root
        .get("html_url")
        .and_then(|v| v.as_str())
        .unwrap_or("https://github.com/sainabob/RallyTune/releases")
        .to_string();

    // 优先使用与 zip 同命名风格的版本化资产（RallyTune-vX.Y.Z-windows-x64.exe），
    // 并优先配对同名 .sha256；旧版 Release 的 RallyTune.exe 作为回退兼容。
    let mut versioned: Option<(String, String)> = None; // (exe_name, url)
    let mut versioned_sha: Vec<(String, String)> = Vec::new(); // (sha_name, url)
    let mut legacy_exe: Option<String> = None;
    let mut legacy_sha: Option<String> = None;
    if let Some(assets) = root.get("assets").and_then(|v| v.as_arr()) {
        for asset in assets {
            let name = asset.get("name").and_then(|v| v.as_str()).unwrap_or("");
            let url = asset
                .get("browser_download_url")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            if !url.starts_with("https://") {
                continue;
            }
            if is_versioned_exe_asset(name) {
                versioned = Some((name.to_string(), url.to_string()));
            } else if is_versioned_sha_asset(name) {
                versioned_sha.push((name.to_string(), url.to_string()));
            } else if name == ASSET_EXE {
                legacy_exe = Some(url.to_string());
            } else if name == ASSET_SHA {
                legacy_sha = Some(url.to_string());
            }
        }
    }
    let (exe_url, sha_url) = if let Some((exe_name, url)) = versioned {
        let want_sha = format!("{}.sha256", exe_name);
        let sha = versioned_sha
            .iter()
            .find(|(n, _)| *n == want_sha)
            .map(|(_, u)| u.clone())
            .or_else(|| legacy_sha.clone());
        (Some(url), sha)
    } else {
        (legacy_exe, legacy_sha)
    };

    Ok(CheckOutcome::Newer(ReleaseInfo {
        version,
        tag: tag.to_string(),
        notes,
        exe_url,
        sha_url,
        html_url,
    }))
}

// ======================== WinHTTP ========================

type HINTERNET = *mut c_void;

const WINHTTP_ACCESS_TYPE_DEFAULT_PROXY: u32 = 0;
/// HTTPS 请求必须带此标志，否则 WinHTTP 会发出明文 HTTP 请求
const WINHTTP_FLAG_SECURE: u32 = 0x0080_0000;
const WINHTTP_ACCESS_TYPE_NAMED_PROXY: u32 = 3;
const WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY: u32 = 4;
const WINHTTP_OPTION_REDIRECT_POLICY: u32 = 88;
const WINHTTP_OPTION_REDIRECT_POLICY_ALWAYS: u32 = 2;
const WINHTTP_QUERY_STATUS_CODE: u32 = 19;
const WINHTTP_QUERY_CONTENT_LENGTH: u32 = 5;
const WINHTTP_QUERY_FLAG_NUMBER: u32 = 0x2000_0000;
const WINHTTP_ADDREQ_FLAG_ADD: u32 = 0x2000_0000;
const WINHTTP_ADDREQ_FLAG_REPLACE: u32 = 0x8000_0000;

#[link(name = "kernel32")]
extern "system" {
    fn GetLastError() -> u32;
}

#[link(name = "winhttp")]
#[allow(non_snake_case)]
extern "system" {
    fn WinHttpOpen(
        psz_agent: *const u16,
        dw_access_type: u32,
        psz_proxy_name: *const u16,
        psz_proxy_bypass: *const u16,
        dw_flags: u32,
    ) -> HINTERNET;
    fn WinHttpConnect(
        h_session: HINTERNET,
        pswz_server_name: *const u16,
        n_server_port: u16,
        dw_reserved: u32,
    ) -> HINTERNET;
    fn WinHttpOpenRequest(
        h_connect: HINTERNET,
        pwsz_verb: *const u16,
        pwsz_object_name: *const u16,
        pwsz_version: *const u16,
        pwsz_referrer: *const u16,
        ppwsz_accept_types: *const *const u16,
        dw_flags: u32,
    ) -> HINTERNET;
    fn WinHttpSetOption(
        h_internet: HINTERNET,
        dw_option: u32,
        lp_buffer: *const c_void,
        dw_buffer_length: u32,
    ) -> i32;
    fn WinHttpAddRequestHeaders(
        h_request: HINTERNET,
        lpsz_headers: *const u16,
        dw_len: u32,
        dw_modifiers: u32,
    ) -> i32;
    fn WinHttpSendRequest(
        h_request: HINTERNET,
        lpsz_headers: *const u16,
        dw_headers_length: u32,
        lp_optional: *mut c_void,
        dw_optional_length: u32,
        dw_total_length: u32,
        dw_context: usize,
    ) -> i32;
    fn WinHttpReceiveResponse(h_request: HINTERNET, lp_reserved: *mut c_void) -> i32;
    fn WinHttpQueryHeaders(
        h_request: HINTERNET,
        dw_info_level: u32,
        pwsz_name: *const u16,
        lp_buffer: *mut c_void,
        lpdw_buffer_length: *mut u32,
        lpdw_index: *mut u32,
    ) -> i32;
    fn WinHttpQueryDataAvailable(
        h_request: HINTERNET,
        lpdw_number_of_bytes_available: *mut u32,
    ) -> i32;
    fn WinHttpReadData(
        h_request: HINTERNET,
        lp_buffer: *mut c_void,
        dw_number_of_bytes_to_read: u32,
        lpdw_number_of_bytes_read: *mut u32,
    ) -> i32;
    fn WinHttpSetTimeouts(
        h_internet: HINTERNET,
        n_resolve_timeout: i32,
        n_connect_timeout: i32,
        n_send_timeout: i32,
        n_receive_timeout: i32,
    ) -> i32;
    fn WinHttpCloseHandle(h_internet: HINTERNET) -> i32;
}

/// RAII 句柄，避免错误分支漏关 WinHTTP 句柄
struct Handle(HINTERNET);
impl Drop for Handle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                WinHttpCloseHandle(self.0);
            }
        }
    }
}

struct HttpRequest {
    _session: Handle,
    _connect: Handle,
    request: Handle,
}

fn win_err(stage: &str, code: u32) -> String {
    let hint = match code {
        12002 => "请求超时",
        12007 => "无法解析服务器名称（请检查网络或代理）",
        12029 => "无法连接到服务器（请检查网络或代理）",
        12030 => "连接被中断",
        12175 => "HTTPS 安全连接失败",
        12045 => "证书校验失败（系统时间或根证书异常）",
        _ => "",
    };
    if hint.is_empty() {
        format!("{}失败（WinHTTP 错误 {}）", stage, code)
    } else {
        format!("{}失败：{}（WinHTTP 错误 {}）", stage, hint, code)
    }
}

fn last_err(stage: &str) -> String {
    let code = unsafe { GetLastError() };
    win_err(stage, code)
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn split_https_url(url: &str) -> Result<(String, String), String> {
    let rest = url
        .strip_prefix("https://")
        .ok_or_else(|| "仅支持 https 地址".to_string())?;
    let (host, path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, "/"),
    };
    if host.is_empty() {
        return Err("URL 缺少主机名".to_string());
    }
    Ok((host.to_string(), path.to_string()))
}

/// 读取常见环境变量中的 HTTP 代理（如 `HTTPS_PROXY=http://127.0.0.1:7890`）。
/// WinHTTP 不支持 SOCKS 代理，遇到 socks:// 时返回 None，交给系统代理设置处理。
fn proxy_from_env() -> Option<String> {
    for key in ["HTTPS_PROXY", "https_proxy", "ALL_PROXY", "all_proxy"] {
        let raw = match std::env::var(key) {
            Ok(v) => v,
            Err(_) => continue,
        };
        let v = raw.trim();
        if v.is_empty() {
            continue;
        }
        let lower = v.to_ascii_lowercase();
        if lower.starts_with("socks") {
            continue;
        }
        let rest = v.split("://").nth(1).unwrap_or(v);
        let authority = rest.split('/').next().unwrap_or("");
        let hostport = authority.rsplit('@').next().unwrap_or(authority);
        if hostport.is_empty() {
            continue;
        }
        return Some(if hostport.contains(':') {
            hostport.to_string()
        } else {
            format!("{}:80", hostport)
        });
    }
    None
}

unsafe fn open_get(url: &str, headers: &str) -> Result<HttpRequest, String> {
    let (host, path) = split_https_url(url)?;
    let agent = wide(&format!("RallyTune/{}", CURRENT_VERSION));
    // 代理选择顺序：环境变量 HTTPS_PROXY/ALL_PROXY → 系统代理自动发现（Win8.1+）→ 默认代理
    let mut session = ptr::null_mut();
    if let Some(proxy) = proxy_from_env() {
        let proxy_w = wide(&proxy);
        let bypass_w = wide("<local>");
        session = WinHttpOpen(
            agent.as_ptr(),
            WINHTTP_ACCESS_TYPE_NAMED_PROXY,
            proxy_w.as_ptr(),
            bypass_w.as_ptr(),
            0,
        );
    }
    if session.is_null() {
        session = WinHttpOpen(
            agent.as_ptr(),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            ptr::null(),
            ptr::null(),
            0,
        );
    }
    if session.is_null() {
        session = WinHttpOpen(
            agent.as_ptr(),
            WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
            ptr::null(),
            ptr::null(),
            0,
        );
    }
    if session.is_null() {
        return Err(last_err("初始化网络"));
    }
    let session = Handle(session);
    WinHttpSetTimeouts(session.0, 8000, 12000, 20000, 30000);
    // 允许跟随重定向（GitHub Release 资源会 302 到 objects.githubusercontent.com）
    let policy = WINHTTP_OPTION_REDIRECT_POLICY_ALWAYS;
    WinHttpSetOption(
        session.0,
        WINHTTP_OPTION_REDIRECT_POLICY,
        &policy as *const u32 as *const c_void,
        std::mem::size_of::<u32>() as u32,
    );

    let host_w = wide(&host);
    let connect = WinHttpConnect(session.0, host_w.as_ptr(), 443, 0);
    if connect.is_null() {
        return Err(last_err("连接服务器"));
    }
    let connect = Handle(connect);

    let verb_w = wide("GET");
    let path_w = wide(&path);
    let request = WinHttpOpenRequest(
        connect.0,
        verb_w.as_ptr(),
        path_w.as_ptr(),
        ptr::null(),
        ptr::null(),
        ptr::null(),
        WINHTTP_FLAG_SECURE,
    );
    if request.is_null() {
        return Err(last_err("创建请求"));
    }
    let req_h = Handle(request);
    // 请求级也设置一次重定向策略（部分系统仅在请求级生效）
    WinHttpSetOption(
        req_h.0,
        WINHTTP_OPTION_REDIRECT_POLICY,
        &policy as *const u32 as *const c_void,
        std::mem::size_of::<u32>() as u32,
    );

    let headers_w: Vec<u16> = headers.encode_utf16().collect();
    if !headers_w.is_empty() {
        WinHttpAddRequestHeaders(
            req_h.0,
            headers_w.as_ptr(),
            headers_w.len() as u32,
            WINHTTP_ADDREQ_FLAG_ADD | WINHTTP_ADDREQ_FLAG_REPLACE,
        );
    }

    if WinHttpSendRequest(req_h.0, ptr::null(), 0, ptr::null_mut(), 0, 0, 0) == 0 {
        return Err(last_err("发送请求"));
    }
    if WinHttpReceiveResponse(req_h.0, ptr::null_mut()) == 0 {
        return Err(last_err("读取响应"));
    }
    Ok(HttpRequest {
        _session: session,
        _connect: connect,
        request: req_h,
    })
}

fn query_status(req: &HttpRequest) -> Result<u32, String> {
    let mut status: u32 = 0;
    let mut len = std::mem::size_of::<u32>() as u32;
    let ok = unsafe {
        WinHttpQueryHeaders(
            req.request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            ptr::null(),
            &mut status as *mut u32 as *mut c_void,
            &mut len,
            ptr::null_mut(),
        )
    };
    if ok == 0 {
        return Err(last_err("读取状态码"));
    }
    Ok(status)
}

fn query_content_length(req: &HttpRequest) -> Option<u64> {
    let mut total: u64 = 0;
    let mut len = std::mem::size_of::<u64>() as u32;
    let ok = unsafe {
        WinHttpQueryHeaders(
            req.request.0,
            WINHTTP_QUERY_CONTENT_LENGTH | WINHTTP_QUERY_FLAG_NUMBER,
            ptr::null(),
            &mut total as *mut u64 as *mut c_void,
            &mut len,
            ptr::null_mut(),
        )
    };
    if ok != 0 && total > 0 {
        Some(total)
    } else {
        None
    }
}

/// 读取响应体分块，回调处理数据
fn read_body(req: &HttpRequest, mut on_chunk: impl FnMut(&[u8]) -> Result<(), String>) -> Result<(), String> {
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let mut avail: u32 = 0;
        if unsafe { WinHttpQueryDataAvailable(req.request.0, &mut avail) } == 0 {
            return Err(last_err("读取响应数据"));
        }
        if avail == 0 {
            return Ok(());
        }
        let want = avail.min(buf.len() as u32) as usize;
        let mut read: u32 = 0;
        if unsafe {
            WinHttpReadData(
                req.request.0,
                buf.as_mut_ptr() as *mut c_void,
                want as u32,
                &mut read,
            )
        } == 0
        {
            return Err(last_err("读取响应数据"));
        }
        if read == 0 {
            return Ok(());
        }
        on_chunk(&buf[..read as usize])?;
    }
}

fn http_get_bytes(url: &str, headers: &str) -> Result<(u32, Vec<u8>), String> {
    let req = unsafe { open_get(url, headers)? };
    let status = query_status(&req)?;
    let mut body = Vec::new();
    read_body(&req, |chunk| {
        if body.len() + chunk.len() > 4 * 1024 * 1024 {
            return Err("响应内容过大".to_string());
        }
        body.extend_from_slice(chunk);
        Ok(())
    })?;
    Ok((status, body))
}

fn http_download(
    url: &str,
    headers: &str,
    dest: &Path,
    progress: &mut dyn FnMut(u64, Option<u64>),
) -> Result<u64, String> {
    let req = unsafe { open_get(url, headers)? };
    let status = query_status(&req)?;
    if status != 200 {
        return Err(format!("下载安装包失败（HTTP {}）", status));
    }
    let total = query_content_length(&req);
    let mut file = File::create(dest).map_err(|e| format!("无法写入临时文件：{}", e))?;
    let mut written: u64 = 0;
    progress(0, total);
    let res = read_body(&req, |chunk| {
        file.write_all(chunk)
            .map_err(|e| format!("写入安装包失败：{}", e))?;
        written += chunk.len() as u64;
        progress(written, total);
        Ok(())
    });
    if let Err(e) = res {
        drop(file);
        let _ = fs::remove_file(dest);
        return Err(e);
    }
    let _ = file.flush();
    Ok(written)
}

// ======================== SHA-256（bcrypt.dll） ========================

#[link(name = "bcrypt")]
#[allow(non_snake_case)]
extern "system" {
    fn BCryptOpenAlgorithmProvider(
        ph_algorithm: *mut *mut c_void,
        psz_algorithm_id: *const u16,
        psz_implementation: *const u16,
        dw_flags: u32,
    ) -> i32;
    fn BCryptCreateHash(
        h_algorithm: *mut c_void,
        ph_hash: *mut *mut c_void,
        pb_hash_object: *mut u8,
        cb_hash_object: u32,
        pb_secret: *mut u8,
        cb_secret: u32,
        dw_flags: u32,
    ) -> i32;
    fn BCryptHashData(h_hash: *mut c_void, pb_input: *const u8, cb_input: u32, dw_flags: u32) -> i32;
    fn BCryptFinishHash(h_hash: *mut c_void, pb_output: *mut u8, cb_output: u32, dw_flags: u32) -> i32;
    fn BCryptDestroyHash(h_hash: *mut c_void) -> i32;
    fn BCryptCloseAlgorithmProvider(h_algorithm: *mut c_void, dw_flags: u32) -> i32;
}

fn nt_err(stage: &str, status: i32) -> String {
    format!("{}失败（NTSTATUS 0x{:08X}）", stage, status as u32)
}

pub fn sha256_file(path: &Path) -> Result<String, String> {
    unsafe {
        let alg_name = wide("SHA256");
        let mut alg: *mut c_void = ptr::null_mut();
        let st = BCryptOpenAlgorithmProvider(&mut alg, alg_name.as_ptr(), ptr::null(), 0);
        if st != 0 {
            return Err(nt_err("初始化 SHA-256", st));
        }
        let mut hash: *mut c_void = ptr::null_mut();
        let st = BCryptCreateHash(alg, &mut hash, ptr::null_mut(), 0, ptr::null_mut(), 0, 0);
        if st != 0 {
            BCryptCloseAlgorithmProvider(alg, 0);
            return Err(nt_err("创建 SHA-256 上下文", st));
        }
        let mut file = match File::open(path) {
            Ok(f) => f,
            Err(e) => {
                BCryptDestroyHash(hash);
                BCryptCloseAlgorithmProvider(alg, 0);
                return Err(format!("无法读取安装包：{}", e));
            }
        };
        let mut buf = [0u8; 64 * 1024];
        loop {
            let n = match file.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) => {
                    BCryptDestroyHash(hash);
                    BCryptCloseAlgorithmProvider(alg, 0);
                    return Err(format!("读取安装包失败：{}", e));
                }
            };
            let st = BCryptHashData(hash, buf.as_ptr(), n as u32, 0);
            if st != 0 {
                BCryptDestroyHash(hash);
                BCryptCloseAlgorithmProvider(alg, 0);
                return Err(nt_err("计算 SHA-256", st));
            }
        }
        let mut digest = [0u8; 32];
        let st = BCryptFinishHash(hash, digest.as_mut_ptr(), 32, 0);
        BCryptDestroyHash(hash);
        BCryptCloseAlgorithmProvider(alg, 0);
        if st != 0 {
            return Err(nt_err("计算 SHA-256", st));
        }
        let mut out = String::with_capacity(64);
        for b in digest {
            out.push_str(&format!("{:02x}", b));
        }
        Ok(out)
    }
}

// ======================== 对外接口 ========================

fn api_headers() -> String {
    format!(
        "User-Agent: RallyTune/{}\r\nAccept: application/vnd.github+json\r\nX-GitHub-Api-Version: 2022-11-28\r\n",
        CURRENT_VERSION
    )
}

/// 查询最新 Release 并与当前版本比较
pub fn check_latest() -> Result<CheckOutcome, String> {
    let (status, body) = http_get_bytes(RELEASES_URL, &api_headers())
        .map_err(|e| format!("{}（请检查网络连接或代理设置）", e))?;
    if status == 404 {
        return Err("仓库尚未发布任何版本".to_string());
    }
    if status == 403 {
        return Err("GitHub API 访问受限（可能触发了匿名请求频率限制，请稍后再试）".to_string());
    }
    if status != 200 {
        return Err(format!("GitHub API 返回 HTTP {}", status));
    }
    let text = String::from_utf8_lossy(&body);
    select_release(&text)
}

/// 解析 `sha256sum` 风格文本的首个 64 位十六进制摘要
fn parse_sha_text(text: &str) -> Option<String> {
    let token = text.split_whitespace().next()?;
    if token.len() == 64 && token.chars().all(|c| c.is_ascii_hexdigit()) {
        Some(token.to_ascii_lowercase())
    } else {
        None
    }
}

/// 下载新版安装包到 `dir/RallyTune.exe`，并尽可能用发布页的 `.sha256` 校验
pub fn download_update(
    info: &ReleaseInfo,
    dir: &Path,
    progress: &mut dyn FnMut(u64, Option<u64>),
) -> Result<PathBuf, String> {
    let url = info
        .exe_url
        .clone()
        .ok_or_else(|| "最新版本未提供自动更新安装包（RallyTune-v*-windows-x64.exe）".to_string())?;
    fs::create_dir_all(dir).map_err(|e| format!("无法创建临时目录：{}", e))?;
    let dest = dir.join("RallyTune.exe");
    let _ = fs::remove_file(&dest);
    let headers = format!(
        "User-Agent: RallyTune/{}\r\nAccept: application/octet-stream\r\n",
        CURRENT_VERSION
    );
    let size = http_download(&url, &headers, &dest, progress)?;
    if size < 64 * 1024 {
        let _ = fs::remove_file(&dest);
        return Err("下载的安装包大小异常".to_string());
    }
    // 可执行文件头检查（MZ）
    let mut head = [0u8; 2];
    if let Ok(mut f) = File::open(&dest) {
        let _ = f.read_exact(&mut head);
    }
    if &head != b"MZ" {
        let _ = fs::remove_file(&dest);
        return Err("下载的文件不是有效的 Windows 可执行程序".to_string());
    }
    if let Some(sha_url) = &info.sha_url {
        let (status, body) = http_get_bytes(sha_url, &format!("User-Agent: RallyTune/{}\r\n", CURRENT_VERSION))?;
        if status == 200 {
            let expected = parse_sha_text(&String::from_utf8_lossy(&body))
                .ok_or_else(|| "校验文件格式无法识别".to_string())?;
            let actual = sha256_file(&dest)?;
            if actual != expected {
                let _ = fs::remove_file(&dest);
                return Err("安装包校验失败：SHA-256 不匹配，已删除下载文件".to_string());
            }
        }
    }
    Ok(dest)
}

// ======================== 更新替换 / 启动自检 / 健康回退 ========================

/// 新版本启动后需稳定运行多久（毫秒）才确认健康
pub const HEALTH_CONFIRM_MS: u32 = 12_000;
/// 旧进程监管新版本启动的最长时间（秒）
pub const SUPERVISOR_TIMEOUT_SECS: u64 = 40;
pub const PENDING_FILE: &str = "update_pending.txt";
pub const ROLLBACK_NOTE_FILE: &str = "update_rollback.txt";

/// 待确认的更新标记（写在用户状态目录，跨进程/跨重启保留）
#[derive(Debug, Clone, PartialEq)]
pub struct PendingUpdate {
    /// 新版本号
    pub version: String,
    /// 被替换掉的旧版本号
    pub from_version: String,
    /// 1 = 刚替换完、等待首次启动；2 = 新版本已启动过（若再次看到说明上次未通过自检）
    pub attempts: u32,
    /// 上一版本 exe 路径（`RallyTune.exe.old`），回退时用
    pub old_path: PathBuf,
}

/// 自动回退说明（重启后的恢复版本读取并弹窗提示）
#[derive(Debug, Clone, PartialEq)]
pub struct RollbackNote {
    pub failed_version: String,
    pub restored_version: String,
    pub reason: String,
}

/// 启动时的健康检查结论
#[derive(Debug, Clone, PartialEq)]
pub enum StartupAction {
    None,
    /// 本次是新版本首次启动：12 秒后确认健康
    Confirming,
    /// 上次启动的新版本未通过自检：文件已回退到上一版本，应启动 `restored_exe` 并退出本进程
    RolledBack { note: RollbackNote, restored_exe: PathBuf },
    RollbackFailed(String),
}

/// 旧进程等待新版本自检的结果
#[derive(Debug, Clone, PartialEq)]
pub enum SuperviseOutcome {
    /// 新版本已确认健康（或存活超过监管窗口）
    Healthy,
    /// 新版本提前退出，已自动回退并拉起恢复版本
    RolledBack(RollbackNote),
    /// 回退/重启失败，旧版本应继续运行并提示用户
    Failed(String),
}

/// apply_update 成功后返回的交接句柄（旧进程据此监管新版本）
pub struct UpdateHandoff {
    pub child: std::process::Child,
    pub current_exe: PathBuf,
    pub old_exe: PathBuf,
    pub pending_path: PathBuf,
    pub new_version: String,
}

pub fn pending_file(state_dir: &Path) -> PathBuf {
    state_dir.join(PENDING_FILE)
}

pub fn rollback_note_file(state_dir: &Path) -> PathBuf {
    state_dir.join(ROLLBACK_NOTE_FILE)
}

fn sibling(cur: &Path, suffix: &str) -> PathBuf {
    let name = cur
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "RallyTune.exe".to_string());
    cur.with_file_name(format!("{}.{}", name, suffix))
}

fn format_pending(p: &PendingUpdate) -> String {
    format!(
        "version={}\nfrom={}\nattempts={}\nold={}\n",
        p.version,
        p.from_version,
        p.attempts,
        p.old_path.display()
    )
}

fn parse_pending(text: &str) -> Option<PendingUpdate> {
    let mut version = None;
    let mut from_version = None;
    let mut attempts = None;
    let mut old_path = None;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let (k, v) = line.split_once('=')?;
        match k.trim() {
            "version" => version = Some(v.trim().to_string()),
            "from" => from_version = Some(v.trim().to_string()),
            "attempts" => attempts = Some(v.trim().parse::<u32>().ok()?),
            "old" => old_path = Some(PathBuf::from(v.trim())),
            _ => {}
        }
    }
    let version: String = version?;
    let from_version: String = from_version?;
    let old_path: PathBuf = old_path?;
    Some(PendingUpdate {
        version,
        from_version,
        attempts: attempts?,
        old_path,
    })
}

pub fn read_pending(path: &Path) -> Option<PendingUpdate> {
    fs::read_to_string(path).ok().and_then(|t| parse_pending(&t))
}

pub fn write_pending(path: &Path, p: &PendingUpdate) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| format!("无法创建更新状态目录：{}", e))?;
    }
    fs::write(path, format_pending(p)).map_err(|e| format!("无法写入更新状态文件：{}", e))
}

fn write_rollback_note(state_dir: &Path, note: &RollbackNote) {
    let _ = fs::create_dir_all(state_dir);
    let reason = note.reason.replace(['\r', '\n'], " ");
    let text = format!(
        "failed={}\nrestored={}\nreason={}\n",
        note.failed_version, note.restored_version, reason
    );
    let _ = fs::write(rollback_note_file(state_dir), text);
}

/// 读取并删除回退说明（供恢复后的进程弹窗提示）
pub fn take_rollback_note(state_dir: &Path) -> Option<RollbackNote> {
    let path = rollback_note_file(state_dir);
    let text = fs::read_to_string(&path).ok()?;
    let _ = fs::remove_file(&path);
    let mut failed = None;
    let mut restored = None;
    let mut reason = String::new();
    for line in text.lines() {
        if let Some(v) = line.strip_prefix("failed=") {
            failed = Some(v.trim().to_string());
        } else if let Some(v) = line.strip_prefix("restored=") {
            restored = Some(v.trim().to_string());
        } else if let Some(v) = line.strip_prefix("reason=") {
            reason = v.trim().to_string();
        }
    }
    Some(RollbackNote {
        failed_version: failed?,
        restored_version: restored?,
        reason,
    })
}

/// 执行回退：当前 exe（失败的新版本）改名为 `.failed`，`.old` 换回 `cur`；
/// 移除待确认标记并写入回退说明。
pub fn rollback_update(
    cur: &Path,
    old: &Path,
    pending_path: &Path,
    state_dir: &Path,
    failed_version: &str,
    restored_version: &str,
    reason: &str,
) -> Result<RollbackNote, String> {
    if !old.exists() {
        return Err(format!("找不到上一版本文件：{}", old.display()));
    }
    let failed = sibling(cur, "failed");
    if failed.exists() {
        let _ = fs::remove_file(&failed);
    }
    fs::rename(cur, &failed).map_err(|e| format!("无法移走新版本程序：{}", e))?;
    if let Err(e) = fs::rename(old, cur) {
        // 恢复现场
        let _ = fs::rename(&failed, cur);
        return Err(format!("无法恢复上一版本程序：{}", e));
    }
    let _ = fs::remove_file(pending_path);
    let note = RollbackNote {
        failed_version: failed_version.to_string(),
        restored_version: restored_version.to_string(),
        reason: reason.to_string(),
    };
    write_rollback_note(state_dir, &note);
    Ok(note)
}

/// 启动时清理更新遗留文件：存在待确认标记时保留 `.old`（供回退），否则一并清理
pub fn cleanup_update_leftovers(cur: &Path, pending_path: &Path) {
    let _ = fs::remove_file(sibling(cur, "new"));
    if pending_path.exists() {
        return;
    }
    for suffix in ["old", "failed"] {
        let p = sibling(cur, suffix);
        if p.exists() {
            let _ = fs::remove_file(&p);
        }
    }
}

/// 以 `--updated`（可选 `--rolledback`）参数重新拉起指定程序
pub fn spawn_updated(exe: &Path, rolled_back: bool) -> Result<(), String> {
    let mut cmd = std::process::Command::new(exe);
    cmd.arg("--updated");
    if rolled_back {
        cmd.arg("--rolledback");
    }
    cmd.spawn()
        .map(|_| ())
        .map_err(|e| format!("无法启动 {}：{}", exe.display(), e))
}

/// 新版本启动时调用：根据待确认标记决定「继续自检」还是「自动回退」
pub fn begin_startup_health(cur: &Path, pending_path: &Path, running_version: &str) -> StartupAction {
    let p = match read_pending(pending_path) {
        Some(p) => p,
        None => {
            if pending_path.exists() {
                // 标记损坏：清理，不影响启动
                let _ = fs::remove_file(pending_path);
            }
            return StartupAction::None;
        }
    };
    if p.version != running_version {
        // 标记对应的不是当前运行版本（例如用户手动换过程序）：清理过期标记，不动文件
        let _ = fs::remove_file(pending_path);
        return StartupAction::None;
    }
    if p.attempts <= 1 {
        // 新版本首次启动：记为已启动过；若本次未确认健康就退出，下次启动将自动回退
        let mut next = p;
        next.attempts = 2;
        let _ = write_pending(pending_path, &next);
        return StartupAction::Confirming;
    }
    // attempts >= 2：上一次启动未通过自检
    let state_dir = pending_path
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_default();
    let reason = "启动后很快退出或崩溃".to_string();
    match rollback_update(
        cur,
        &p.old_path,
        pending_path,
        &state_dir,
        &p.version,
        &p.from_version,
        &reason,
    ) {
        Ok(note) => StartupAction::RolledBack {
            note,
            restored_exe: cur.to_path_buf(),
        },
        Err(e) => StartupAction::RollbackFailed(e),
    }
}

/// 新版本通过启动自检：移除待确认标记，并稍后在后台清理 `.old` / `.failed`（旧进程可能尚未退出）
pub fn confirm_healthy(pending_path: &Path, cur: &Path) {
    let _ = fs::remove_file(pending_path);
    let old = sibling(cur, "old");
    let failed = sibling(cur, "failed");
    let staged = sibling(cur, "new");
    std::thread::spawn(move || {
        for _ in 0..60 {
            let _ = fs::remove_file(&staged);
            let mut left = false;
            for p in [&old, &failed] {
                if p.exists() && fs::remove_file(p).is_err() {
                    left = true;
                }
            }
            if !left {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(500));
        }
    });
}

fn exit_desc(status: &std::process::ExitStatus) -> String {
    match status.code() {
        Some(c) => format!("退出码 {}", c),
        None => "进程异常终止".to_string(),
    }
}

/// 旧进程监管新版本：等待新版本通过自检（标记被删除）；若新版本提前退出则自动回退并重启
pub fn supervise_update(h: &mut UpdateHandoff, state_dir: &Path) -> SuperviseOutcome {
    supervise_update_with(h, state_dir, &mut |exe| spawn_updated(exe, true))
}

fn supervise_update_with(
    h: &mut UpdateHandoff,
    state_dir: &Path,
    spawn_restored: &mut dyn FnMut(&Path) -> Result<(), String>,
) -> SuperviseOutcome {
    let start = std::time::Instant::now();
    loop {
        if !h.pending_path.exists() {
            return SuperviseOutcome::Healthy;
        }
        match h.child.try_wait() {
            Ok(Some(status)) => {
                let reason = format!("启动后很快退出（{}）", exit_desc(&status));
                match rollback_update(
                    &h.current_exe,
                    &h.old_exe,
                    &h.pending_path,
                    state_dir,
                    &h.new_version,
                    CURRENT_VERSION,
                    &reason,
                ) {
                    Ok(note) => match spawn_restored(&h.current_exe) {
                        Ok(()) => return SuperviseOutcome::RolledBack(note),
                        Err(e) => {
                            return SuperviseOutcome::Failed(format!(
                                "已恢复上一版本程序文件，但重新启动失败：{}\n\n请手动运行 RallyTune.exe。",
                                e
                            ))
                        }
                    },
                    Err(e) => {
                        return SuperviseOutcome::Failed(format!(
                            "新版本启动失败，且自动回退未完成：{}\n\n请前往 GitHub Releases 手动下载并重新安装。",
                            e
                        ))
                    }
                }
            }
            Ok(None) => {}
            Err(e) => {
                if h.pending_path.exists() {
                    return SuperviseOutcome::Failed(format!("无法确认新版本运行状态：{}", e));
                }
                return SuperviseOutcome::Healthy;
            }
        }
        if start.elapsed() >= std::time::Duration::from_secs(SUPERVISOR_TIMEOUT_SECS) {
            // 新版本进程仍存活，视为交接成功
            return SuperviseOutcome::Healthy;
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
}

/// 用新版本替换当前正在运行的程序，并启动新进程（带 --updated 参数）。
/// 会先写出待确认标记；`before_spawn` 在替换完成、启动新版本之前调用（用于释放单实例互斥体）。
/// 调用成功后应监管 `UpdateHandoff`（`supervise_update`），成功或回退后本进程再退出。
pub fn apply_update(
    new_exe: &Path,
    new_version: &str,
    state_dir: &Path,
    before_spawn: &mut dyn FnMut(),
) -> Result<UpdateHandoff, String> {
    let cur = std::env::current_exe().map_err(|e| format!("无法定位当前程序：{}", e))?;
    let dir = cur
        .parent()
        .ok_or_else(|| "无法定位程序所在目录".to_string())?;
    let name = cur
        .file_name()
        .ok_or_else(|| "程序路径异常".to_string())?
        .to_string_lossy()
        .to_string();
    let staged = dir.join(format!("{}.new", name));
    let old = dir.join(format!("{}.old", name));
    let pending_path = pending_file(state_dir);
    let _ = fs::remove_file(&staged);
    fs::copy(new_exe, &staged)
        .map_err(|e| format!("写入新版本失败（程序目录可能没有写入权限）：{}", e))?;

    let pending = PendingUpdate {
        version: new_version.to_string(),
        from_version: CURRENT_VERSION.to_string(),
        attempts: 1,
        old_path: old.clone(),
    };
    if let Err(e) = write_pending(&pending_path, &pending) {
        let _ = fs::remove_file(&staged);
        return Err(e);
    }

    let _ = fs::remove_file(&old);
    if let Err(e) = fs::rename(&cur, &old) {
        let _ = fs::remove_file(&staged);
        let _ = fs::remove_file(&pending_path);
        return Err(format!("无法替换正在运行的程序：{}", e));
    }
    if let Err(e) = fs::rename(&staged, &cur) {
        // 回滚到旧版本
        let _ = fs::rename(&old, &cur);
        let _ = fs::remove_file(&staged);
        let _ = fs::remove_file(&pending_path);
        return Err(format!("替换程序失败：{}", e));
    }
    // 文件替换完成：先释放单实例互斥体，再启动新版本
    before_spawn();
    let mut cmd = std::process::Command::new(&cur);
    cmd.arg("--updated");
    match cmd.spawn() {
        Ok(child) => Ok(UpdateHandoff {
            child,
            current_exe: cur,
            old_exe: old,
            pending_path,
            new_version: new_version.to_string(),
        }),
        Err(e) => {
            let _ = fs::remove_file(&cur);
            let _ = fs::rename(&old, &cur);
            let _ = fs::remove_file(&pending_path);
            Err(format!("启动新版本失败：{}", e))
        }
    }
}

/// 旧版本留下的 `update_last_check.txt` 迁移到用户状态目录（新位置已有则删除旧文件）
pub fn migrate_legacy_state(state_dir: &Path, legacy_last_check: &Path) {
    let new_path = state_dir.join("update_last_check.txt");
    if new_path.exists() {
        if legacy_last_check.exists() {
            let _ = fs::remove_file(legacy_last_check);
        }
        return;
    }
    if legacy_last_check.exists() {
        let _ = fs::create_dir_all(state_dir);
        if fs::rename(legacy_last_check, &new_path).is_err()
            && fs::copy(legacy_last_check, &new_path).is_ok()
        {
            let _ = fs::remove_file(legacy_last_check);
        }
    }
}

/// 默认下载目录：`%TEMP%\RallyTune-update`
pub fn default_download_dir() -> PathBuf {
    std::env::temp_dir().join("RallyTune-update")
}

/// 自动检查节流：读取上次检查时间（Unix 秒），从未检查过返回 0
pub fn last_auto_check(state_file: &Path) -> u64 {
    fs::read_to_string(state_file)
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .unwrap_or(0)
}

pub fn record_auto_check(state_file: &Path) {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    if let Some(dir) = state_file.parent() {
        let _ = fs::create_dir_all(dir);
    }
    let _ = fs::write(state_file, now.to_string());
}

/// 把更新说明压缩成适合弹窗展示的几行
pub fn summarize_notes(notes: &str, max_lines: usize, max_chars: usize) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    for raw in notes.lines() {
        let line = raw
            .trim()
            .trim_start_matches('#')
            .trim()
            .trim_start_matches(['-', '*', '•'])
            .trim();
        if line.is_empty() {
            continue;
        }
        let cleaned: String = line.chars().take(max_chars).collect();
        let cleaned = if line.chars().count() > max_chars {
            format!("{}…", cleaned)
        } else {
            cleaned
        };
        lines.push(cleaned);
        if lines.len() >= max_lines {
            break;
        }
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_version_and_compare() {
        assert_eq!(parse_version("v0.2.0"), Some((0, 2, 0)));
        assert_eq!(parse_version("1.10.3-beta.1"), Some((1, 10, 3)));
        assert_eq!(parse_version("0.2"), Some((0, 2, 0)));
        assert_eq!(parse_version("abc"), None);
        assert!(is_newer("0.2.0", "0.1.0"));
        assert!(is_newer("v0.10.0", "0.9.9"));
        assert!(!is_newer("0.2.0", "0.2.0"));
        assert!(!is_newer("0.1.9", "0.2.0"));
        assert!(!is_newer("bad", "0.2.0"));
    }

    #[test]
    fn test_select_release_newer() {
        let body = r#####"{
          "tag_name": "v9.9.9",
          "html_url": "https://github.com/sainabob/RallyTune/releases/tag/v9.9.9",
          "body": "## 更新内容\n- 支持托盘图标\n- 自动升级\n",
          "assets": [
            {"name": "RallyTune-v9.9.9-windows-x64.zip", "browser_download_url": "https://example.com/a.zip"},
            {"name": "RallyTune-v9.9.9-windows-x64.zip.sha256", "browser_download_url": "https://example.com/a.zip.sha256"},
            {"name": "RallyTune-v9.9.9-windows-x64.exe", "browser_download_url": "https://github.com/sainabob/RallyTune/releases/download/v9.9.9/RallyTune-v9.9.9-windows-x64.exe"},
            {"name": "RallyTune-v9.9.9-windows-x64.exe.sha256", "browser_download_url": "https://github.com/sainabob/RallyTune/releases/download/v9.9.9/RallyTune-v9.9.9-windows-x64.exe.sha256"}
          ]
        }"#####;
        match select_release(body).unwrap() {
            CheckOutcome::Newer(info) => {
                assert_eq!(info.version, "9.9.9");
                assert_eq!(info.tag, "v9.9.9");
                assert_eq!(info.exe_url.as_deref(), Some("https://github.com/sainabob/RallyTune/releases/download/v9.9.9/RallyTune-v9.9.9-windows-x64.exe"));
                assert_eq!(info.sha_url.as_deref(), Some("https://github.com/sainabob/RallyTune/releases/download/v9.9.9/RallyTune-v9.9.9-windows-x64.exe.sha256"));
                assert!(info.notes.contains("托盘图标"));
            }
            other => panic!("应检测到新版本：{:?}", other),
        }
    }

    #[test]
    fn test_select_release_legacy_asset_names_still_supported() {
        let body = r#####"{
          "tag_name": "v9.9.8",
          "assets": [
            {"name": "RallyTune.exe", "browser_download_url": "https://github.com/sainabob/RallyTune/releases/download/v9.9.8/RallyTune.exe"},
            {"name": "RallyTune.exe.sha256", "browser_download_url": "https://github.com/sainabob/RallyTune/releases/download/v9.9.8/RallyTune.exe.sha256"}
          ]
        }"#####;
        match select_release(body).unwrap() {
            CheckOutcome::Newer(info) => {
                assert_eq!(info.exe_url.as_deref(), Some("https://github.com/sainabob/RallyTune/releases/download/v9.9.8/RallyTune.exe"));
                assert_eq!(info.sha_url.as_deref(), Some("https://github.com/sainabob/RallyTune/releases/download/v9.9.8/RallyTune.exe.sha256"));
            }
            other => panic!("应检测到新版本：{:?}", other),
        }
    }

    #[test]
    fn test_select_release_same_or_older_is_up_to_date() {
        let body = format!(
            r#"{{"tag_name":"v{}","assets":[]}}"#,
            CURRENT_VERSION
        );
        assert_eq!(
            select_release(&body).unwrap(),
            CheckOutcome::UpToDate(CURRENT_VERSION.to_string())
        );
        assert_eq!(
            select_release(r#"{"tag_name":"v0.0.1"}"#).unwrap(),
            CheckOutcome::UpToDate(CURRENT_VERSION.to_string())
        );
        assert!(select_release(r#"{"message":"Not Found"}"#).is_err());
        assert!(select_release("not json").is_err());
    }

    #[test]
    fn test_parse_sha_text() {
        let h = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert_eq!(parse_sha_text(&format!("{}  RallyTune.exe\n", h)).as_deref(), Some(h));
        assert_eq!(parse_sha_text("deadbeef  x"), None);
        assert_eq!(parse_sha_text(""), None);
    }

    #[test]
    fn test_summarize_notes() {
        let lines = summarize_notes("## 更新内容\n- A\n\n- B\n- C\n- D", 2, 10);
        assert_eq!(lines, vec!["更新内容", "A"]);
        assert_eq!(summarize_notes("", 3, 10).len(), 0);
    }

    #[test]
    fn test_sha256_file_known_vector() {
        // "abc" 的 SHA-256
        let p = std::env::temp_dir().join("rallytune_sha_test_abc.txt");
        fs::write(&p, b"abc").unwrap();
        let got = sha256_file(&p).unwrap();
        let _ = fs::remove_file(&p);
        assert_eq!(
            got,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("rallytune-test-{}-{}", tag, std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn test_pending_roundtrip() {
        let dir = temp_dir("pending");
        let path = dir.join(PENDING_FILE);
        let p = PendingUpdate {
            version: "9.9.9".to_string(),
            from_version: "0.2.0".to_string(),
            attempts: 1,
            old_path: dir.join("RallyTune.exe.old"),
        };
        write_pending(&path, &p).unwrap();
        assert_eq!(read_pending(&path), Some(p));
        assert_eq!(parse_pending("garbage"), None);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_health_first_start_confirms_healthy() {
        let dir = temp_dir("health-ok");
        let pending = dir.join(PENDING_FILE);
        let cur = dir.join("RallyTune.exe");
        fs::write(&cur, "new").unwrap();
        let p = PendingUpdate {
            version: "0.2.1".to_string(),
            from_version: "0.2.0".to_string(),
            attempts: 1,
            old_path: dir.join("RallyTune.exe.old"),
        };
        write_pending(&pending, &p).unwrap();
        assert_eq!(
            begin_startup_health(&cur, &pending, "0.2.1"),
            StartupAction::Confirming
        );
        assert_eq!(read_pending(&pending).unwrap().attempts, 2);
        confirm_healthy(&pending, &cur);
        assert!(!pending.exists());
        // 确认后再次启动不再进入自检
        assert_eq!(
            begin_startup_health(&cur, &pending, "0.2.1"),
            StartupAction::None
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_health_crash_on_second_start_rolls_back() {
        let dir = temp_dir("health-crash");
        let state = dir.join("state");
        fs::create_dir_all(&state).unwrap();
        let pending = pending_file(&state);
        let cur = dir.join("RallyTune.exe");
        let old = dir.join("RallyTune.exe.old");
        fs::write(&cur, "NEW-BROKEN").unwrap();
        fs::write(&old, "OLD-GOOD").unwrap();
        write_pending(
            &pending,
            &PendingUpdate {
                version: "0.2.1".to_string(),
                from_version: "0.2.0".to_string(),
                attempts: 2,
                old_path: old.clone(),
            },
        )
        .unwrap();
        match begin_startup_health(&cur, &pending, "0.2.1") {
            StartupAction::RolledBack { note, restored_exe } => {
                assert_eq!(note.failed_version, "0.2.1");
                assert_eq!(note.restored_version, "0.2.0");
                assert!(note.reason.contains("退出或崩溃"));
                assert_eq!(restored_exe, cur);
            }
            other => panic!("应触发自动回退：{:?}", other),
        }
        assert_eq!(fs::read_to_string(&cur).unwrap(), "OLD-GOOD");
        assert!(!old.exists());
        assert_eq!(
            fs::read_to_string(dir.join("RallyTune.exe.failed")).unwrap(),
            "NEW-BROKEN"
        );
        assert!(!pending.exists());
        let note = take_rollback_note(&state).expect("应写入回退说明");
        assert_eq!(note.failed_version, "0.2.1");
        assert_eq!(note.restored_version, "0.2.0");
        assert!(take_rollback_note(&state).is_none());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_health_version_mismatch_clears_marker() {
        let dir = temp_dir("health-mismatch");
        let pending = dir.join(PENDING_FILE);
        let cur = dir.join("RallyTune.exe");
        let old = dir.join("RallyTune.exe.old");
        fs::write(&cur, "CUR").unwrap();
        fs::write(&old, "OLD").unwrap();
        write_pending(
            &pending,
            &PendingUpdate {
                version: "9.9.9".to_string(),
                from_version: "0.2.0".to_string(),
                attempts: 2,
                old_path: old.clone(),
            },
        )
        .unwrap();
        assert_eq!(
            begin_startup_health(&cur, &pending, "0.2.0"),
            StartupAction::None
        );
        assert!(!pending.exists());
        assert_eq!(fs::read_to_string(&cur).unwrap(), "CUR");
        assert!(old.exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_health_missing_old_reports_failure() {
        let dir = temp_dir("health-noold");
        let pending = dir.join(PENDING_FILE);
        let cur = dir.join("RallyTune.exe");
        fs::write(&cur, "NEW").unwrap();
        write_pending(
            &pending,
            &PendingUpdate {
                version: "0.2.1".to_string(),
                from_version: "0.2.0".to_string(),
                attempts: 2,
                old_path: dir.join("RallyTune.exe.old"),
            },
        )
        .unwrap();
        match begin_startup_health(&cur, &pending, "0.2.1") {
            StartupAction::RollbackFailed(msg) => assert!(msg.contains("上一版本")),
            other => panic!("应报告回退失败：{:?}", other),
        }
        // 当前程序文件未被破坏
        assert_eq!(fs::read_to_string(&cur).unwrap(), "NEW");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_supervisor_rolls_back_when_child_exits_early() {
        let dir = temp_dir("supervise");
        let state = dir.join("state");
        fs::create_dir_all(&state).unwrap();
        let cur = dir.join("RallyTune.exe");
        let old = dir.join("RallyTune.exe.old");
        let pending = pending_file(&state);
        fs::write(&cur, "NEW").unwrap();
        fs::write(&old, "OLD").unwrap();
        write_pending(
            &pending,
            &PendingUpdate {
                version: "0.2.1".to_string(),
                from_version: "0.2.0".to_string(),
                attempts: 1,
                old_path: old.clone(),
            },
        )
        .unwrap();
        let child = std::process::Command::new("cmd")
            .args(["/C", "exit 3"])
            .spawn()
            .unwrap();
        let mut h = UpdateHandoff {
            child,
            current_exe: cur.clone(),
            old_exe: old.clone(),
            pending_path: pending.clone(),
            new_version: "0.2.1".to_string(),
        };
        let mut spawned: Vec<PathBuf> = Vec::new();
        let out = supervise_update_with(&mut h, &state, &mut |exe| {
            spawned.push(exe.to_path_buf());
            Ok(())
        });
        match out {
            SuperviseOutcome::RolledBack(note) => {
                assert_eq!(note.failed_version, "0.2.1");
                assert_eq!(note.restored_version, CURRENT_VERSION);
                assert!(note.reason.contains("退出"));
            }
            other => panic!("监管器应触发回退：{:?}", other),
        }
        assert_eq!(spawned, vec![cur.clone()]);
        assert_eq!(fs::read_to_string(&cur).unwrap(), "OLD");
        assert_eq!(
            fs::read_to_string(dir.join("RallyTune.exe.failed")).unwrap(),
            "NEW"
        );
        assert!(!pending.exists());
        assert!(take_rollback_note(&state).is_some());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_supervisor_healthy_when_marker_already_gone() {
        let dir = temp_dir("supervise-ok");
        let state = dir.join("state");
        fs::create_dir_all(&state).unwrap();
        let cur = dir.join("RallyTune.exe");
        fs::write(&cur, "NEW").unwrap();
        let child = std::process::Command::new("cmd")
            .args(["/C", "exit 0"])
            .spawn()
            .unwrap();
        let mut h = UpdateHandoff {
            child,
            current_exe: cur.clone(),
            old_exe: dir.join("RallyTune.exe.old"),
            pending_path: pending_file(&state),
            new_version: "0.2.1".to_string(),
        };
        let mut called = false;
        let out = supervise_update_with(&mut h, &state, &mut |_| {
            called = true;
            Ok(())
        });
        assert_eq!(out, SuperviseOutcome::Healthy);
        assert!(!called);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_cleanup_update_leftovers_keeps_old_while_pending() {
        let dir = temp_dir("cleanup");
        let cur = dir.join("RallyTune.exe");
        let old = dir.join("RallyTune.exe.old");
        let failed = dir.join("RallyTune.exe.failed");
        let staged = dir.join("RallyTune.exe.new");
        let pending = dir.join(PENDING_FILE);
        for p in [&cur, &old, &failed, &staged] {
            fs::write(p, "x").unwrap();
        }
        fs::write(&pending, "version=0.2.1\n").unwrap();
        cleanup_update_leftovers(&cur, &pending);
        assert!(old.exists(), "有待确认标记时应保留 .old 供回退");
        assert!(!staged.exists());
        assert!(failed.exists());
        fs::remove_file(&pending).unwrap();
        cleanup_update_leftovers(&cur, &pending);
        assert!(!old.exists());
        assert!(!failed.exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_migrate_legacy_state() {
        let dir = temp_dir("migrate");
        let state = dir.join("state");
        let legacy = dir.join("update_last_check.txt");
        fs::write(&legacy, "1797433739").unwrap();
        migrate_legacy_state(&state, &legacy);
        assert!(!legacy.exists());
        assert_eq!(
            fs::read_to_string(state.join("update_last_check.txt")).unwrap(),
            "1797433739"
        );
        // 新位置已有数据时，旧文件被清理、新数据保持不变
        fs::write(state.join("update_last_check.txt"), "111").unwrap();
        fs::write(&legacy, "222").unwrap();
        migrate_legacy_state(&state, &legacy);
        assert!(!legacy.exists());
        assert_eq!(
            fs::read_to_string(state.join("update_last_check.txt")).unwrap(),
            "111"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    #[ignore]
    fn test_network_check_latest() {
        println!("{:?}", check_latest());
    }

    /// 需要外网：验证 HTTPS 下载、GitHub 302 重定向跟随与进度回调
    #[test]
    #[ignore]
    fn test_network_download_with_redirect() {
        let url = "https://github.com/BurntSushi/ripgrep/releases/download/14.1.1/ripgrep-14.1.1-x86_64-pc-windows-msvc.zip";
        let dest = std::env::temp_dir().join("rallytune_dl_test.bin");
        let mut last = 0u64;
        let mut total = None;
        let n = http_download(url, "User-Agent: RallyTune-test\r\n", &dest, &mut |done, t| {
            last = done;
            total = t;
        })
        .expect("下载应成功（含 302 重定向）");
        println!("downloaded {} bytes (last {}, total {:?})", n, last, total);
        let head = fs::read(&dest).unwrap();
        assert!(n > 1024 * 1024);
        assert_eq!(&head[..2], b"PK"); // zip 文件头
        let _ = fs::remove_file(&dest);
    }
}
