use std::ffi::c_void;
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::GlobalFree;
use windows::Win32::Networking::WinHttp::{
    WinHttpCloseHandle, WinHttpConnect, WinHttpGetIEProxyConfigForCurrentUser, WinHttpOpen,
    WinHttpOpenRequest, WinHttpQueryDataAvailable, WinHttpQueryHeaders, WinHttpReadData,
    WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetOption, WinHttpSetTimeouts,
    SECURITY_FLAG_IGNORE_CERT_CN_INVALID, SECURITY_FLAG_IGNORE_CERT_DATE_INVALID,
    SECURITY_FLAG_IGNORE_CERT_WRONG_USAGE, SECURITY_FLAG_IGNORE_UNKNOWN_CA,
    WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_ACCESS_TYPE_NAMED_PROXY,
    WINHTTP_ACCESS_TYPE_NO_PROXY, WINHTTP_CURRENT_USER_IE_PROXY_CONFIG, WINHTTP_FLAG_SECURE,
    WINHTTP_OPEN_REQUEST_FLAGS, WINHTTP_OPTION_SECURITY_FLAGS, WINHTTP_QUERY_FLAG_NUMBER,
    WINHTTP_QUERY_STATUS_CODE,
};

#[derive(Debug, Clone)]
pub struct HttpResponse {
    pub status_code: u16,
    pub body: String,
}

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn normalize_proxy_for_winhttp(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    // Strip scheme prefix like "http://" or "https://" when present for simple proxy strings
    let stripped = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
        .unwrap_or(trimmed)
        .trim_end_matches('/');
    if stripped.is_empty() {
        None
    } else {
        Some(stripped.to_string())
    }
}

fn detect_system_proxy() -> Option<String> {
    // 1. Check standard proxy environment variables first (matches CLI/dev shells)
    for var in ["HTTPS_PROXY", "https_proxy", "HTTP_PROXY", "http_proxy", "ALL_PROXY", "all_proxy"] {
        if let Ok(val) = std::env::var(var) {
            if let Some(p) = normalize_proxy_for_winhttp(&val) {
                return Some(p);
            }
        }
    }

    // 2. Check Windows per-user IE/System proxy settings
    unsafe {
        let mut cfg = WINHTTP_CURRENT_USER_IE_PROXY_CONFIG::default();
        if WinHttpGetIEProxyConfigForCurrentUser(&mut cfg).is_ok() {
            let proxy_str = if !cfg.lpszProxy.is_null() {
                cfg.lpszProxy.to_string().ok()
            } else {
                None
            };
            if !cfg.lpszAutoConfigUrl.is_null() {
                let _ = GlobalFree(windows::Win32::Foundation::HGLOBAL(
                    cfg.lpszAutoConfigUrl.0 as *mut c_void,
                ));
            }
            if !cfg.lpszProxy.is_null() {
                let _ = GlobalFree(windows::Win32::Foundation::HGLOBAL(
                    cfg.lpszProxy.0 as *mut c_void,
                ));
            }
            if !cfg.lpszProxyBypass.is_null() {
                let _ = GlobalFree(windows::Win32::Foundation::HGLOBAL(
                    cfg.lpszProxyBypass.0 as *mut c_void,
                ));
            }
            if let Some(raw) = proxy_str {
                if let Some(p) = normalize_proxy_for_winhttp(&raw) {
                    return Some(p);
                }
            }
        }
    }
    None
}

struct WinHttpHandle(*mut c_void);

impl Drop for WinHttpHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = WinHttpCloseHandle(self.0);
            }
        }
    }
}

fn perform_request(
    host: &str,
    port: u16,
    secure: bool,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<&[u8]>,
    proxy_override: Option<&str>,
    force_no_proxy: bool,
    allow_self_signed: bool,
    timeout_ms: i32,
) -> Result<HttpResponse, String> {
    unsafe {
        let ua = to_wide_null("ai-quota-pill/0.1");
        let proxy_wide = proxy_override.map(to_wide_null);
        let bypass_wide = to_wide_null("localhost;127.0.0.1;<local>");

        let (access_type, proxy_ptr, bypass_ptr) = if force_no_proxy {
            (WINHTTP_ACCESS_TYPE_NO_PROXY, PCWSTR::null(), PCWSTR::null())
        } else if let Some(ref pw) = proxy_wide {
            (
                WINHTTP_ACCESS_TYPE_NAMED_PROXY,
                PCWSTR(pw.as_ptr()),
                PCWSTR(bypass_wide.as_ptr()),
            )
        } else {
            (
                WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                PCWSTR::null(),
                PCWSTR::null(),
            )
        };

        let session = WinHttpOpen(PCWSTR(ua.as_ptr()), access_type, proxy_ptr, bypass_ptr, 0);
        if session.is_null() {
            return Err(format!(
                "WinHttpOpen failed: {:?}",
                windows::core::Error::from_win32()
            ));
        }
        let session = WinHttpHandle(session);

        let _ = WinHttpSetTimeouts(session.0, timeout_ms, timeout_ms, timeout_ms, timeout_ms);

        let host_w = to_wide_null(host);
        let connect = WinHttpConnect(session.0, PCWSTR(host_w.as_ptr()), port, 0);
        if connect.is_null() {
            return Err(format!(
                "WinHttpConnect failed: {:?}",
                windows::core::Error::from_win32()
            ));
        }
        let connect = WinHttpHandle(connect);

        let method_w = to_wide_null(method);
        let path_w = to_wide_null(path);
        let flags = if secure {
            WINHTTP_FLAG_SECURE
        } else {
            WINHTTP_OPEN_REQUEST_FLAGS(0)
        };
        let request = WinHttpOpenRequest(
            connect.0,
            PCWSTR(method_w.as_ptr()),
            PCWSTR(path_w.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            flags,
        );
        if request.is_null() {
            return Err(format!(
                "WinHttpOpenRequest failed: {:?}",
                windows::core::Error::from_win32()
            ));
        }
        let request = WinHttpHandle(request);

        if secure && allow_self_signed {
            let sec_flags: u32 = SECURITY_FLAG_IGNORE_UNKNOWN_CA
                | SECURITY_FLAG_IGNORE_CERT_CN_INVALID
                | SECURITY_FLAG_IGNORE_CERT_DATE_INVALID
                | SECURITY_FLAG_IGNORE_CERT_WRONG_USAGE;
            WinHttpSetOption(
                Some(request.0),
                WINHTTP_OPTION_SECURITY_FLAGS,
                Some(std::slice::from_raw_parts(
                    &sec_flags as *const u32 as *const u8,
                    std::mem::size_of::<u32>(),
                )),
            )
            .map_err(|e| format!("WinHttpSetOption(SECURITY_FLAGS) failed: {e}"))?;
        }

        let mut header_block = String::new();
        for (k, v) in headers {
            header_block.push_str(k);
            header_block.push_str(": ");
            header_block.push_str(v);
            header_block.push_str("\r\n");
        }
        let headers_w = if header_block.is_empty() {
            None
        } else {
            Some(to_wide_null(&header_block))
        };

        let (body_ptr, body_len) = match body {
            Some(b) if !b.is_empty() => (Some(b.as_ptr() as *const c_void), b.len() as u32),
            _ => (None, 0),
        };

        WinHttpSendRequest(
            request.0,
            headers_w.as_deref().map(|w| &w[..w.len() - 1]),
            body_ptr,
            body_len,
            body_len,
            0,
        )
        .map_err(|e| format!("WinHttpSendRequest failed: {e}"))?;

        WinHttpReceiveResponse(request.0, std::ptr::null_mut())
            .map_err(|e| format!("WinHttpReceiveResponse failed: {e}"))?;

        let mut status_code: u32 = 0;
        let mut status_size = std::mem::size_of::<u32>() as u32;
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(&mut status_code as *mut u32 as *mut c_void),
            &mut status_size,
            std::ptr::null_mut(),
        )
        .map_err(|e| format!("WinHttpQueryHeaders(STATUS_CODE) failed: {e}"))?;

        let mut bytes = Vec::with_capacity(4096);
        loop {
            let mut avail: u32 = 0;
            WinHttpQueryDataAvailable(request.0, &mut avail)
                .map_err(|e| format!("WinHttpQueryDataAvailable failed: {e}"))?;
            if avail == 0 {
                break;
            }
            if bytes.len() + avail as usize > 4 * 1024 * 1024 {
                return Err("HTTP response exceeded 4MB limit".to_string());
            }
            let start = bytes.len();
            bytes.resize(start + avail as usize, 0);
            let mut read: u32 = 0;
            WinHttpReadData(
                request.0,
                bytes[start..].as_mut_ptr() as *mut c_void,
                avail,
                &mut read,
            )
            .map_err(|e| format!("WinHttpReadData failed: {e}"))?;
            bytes.truncate(start + read as usize);
            if read == 0 {
                break;
            }
        }

        let _ = PWSTR::null();
        let text = String::from_utf8_lossy(&bytes).into_owned();
        Ok(HttpResponse {
            status_code: status_code as u16,
            body: text,
        })
    }
}

/// HTTPS GET for Codex wham/usage only, honoring system/env proxy settings.
pub fn https_get_with_system_proxy(
    host: &str,
    path: &str,
    headers: &[(&str, &str)],
    timeout_ms: i32,
) -> Result<HttpResponse, String> {
    let proxy = detect_system_proxy();
    perform_request(
        host,
        443,
        true,
        "GET",
        path,
        headers,
        None,
        proxy.as_deref(),
        false,
        false,
        timeout_ms,
    )
}

/// Strictly loopback-only POST for Antigravity daemon.
/// Host is hard-coded to "127.0.0.1" and proxy is explicitly disabled.
pub fn loopback_post_json(
    use_https: bool,
    port: u16,
    path: &str,
    headers: &[(&str, &str)],
    json_body: &[u8],
    timeout_ms: i32,
) -> Result<HttpResponse, String> {
    const LOOPBACK_HOST: &str = "127.0.0.1";
    perform_request(
        LOOPBACK_HOST,
        port,
        use_https,
        "POST",
        path,
        headers,
        Some(json_body),
        None,
        true,
        use_https,
        timeout_ms,
    )
}
