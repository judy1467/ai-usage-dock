use std::fmt;
use std::time::Duration;

#[derive(Debug, Clone)]
pub struct HttpRequest {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
    pub timeout: Duration,
    pub allow_loopback_insecure: bool,
    pub bypass_proxy: bool,
}

#[derive(Debug, Clone)]
pub struct HttpResponse {
    pub status: u16,
    pub body: String,
}

#[derive(Debug, Clone)]
pub struct HttpError {
    pub message: String,
}

impl fmt::Display for HttpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for HttpError {}

pub trait HttpTransport: Send + Sync {
    fn send(&self, request: &HttpRequest) -> Result<HttpResponse, HttpError>;
}

#[derive(Debug, Clone, Default)]
pub struct WinHttpTransport;

#[cfg(windows)]
impl HttpTransport for WinHttpTransport {
    fn send(&self, request: &HttpRequest) -> Result<HttpResponse, HttpError> {
        winhttp_impl::send(request)
    }
}

#[cfg(not(windows))]
impl HttpTransport for WinHttpTransport {
    fn send(&self, _request: &HttpRequest) -> Result<HttpResponse, HttpError> {
        Err(HttpError {
            message: "WinHttpTransport is only supported on Windows".to_string(),
        })
    }
}

#[cfg(windows)]
mod winhttp_impl {
    use std::ffi::c_void;
    use std::ptr;

    use windows::core::PCWSTR;
    use windows::Win32::Networking::WinHttp::{
        WinHttpAddRequestHeaders, WinHttpCloseHandle, WinHttpConnect, WinHttpOpen,
        WinHttpOpenRequest, WinHttpQueryDataAvailable, WinHttpQueryHeaders, WinHttpReadData,
        WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetOption, WinHttpSetTimeouts,
        SECURITY_FLAG_IGNORE_CERT_CN_INVALID, SECURITY_FLAG_IGNORE_CERT_DATE_INVALID,
        SECURITY_FLAG_IGNORE_CERT_WRONG_USAGE, SECURITY_FLAG_IGNORE_UNKNOWN_CA,
        WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_ACCESS_TYPE_NO_PROXY, WINHTTP_ADDREQ_FLAG_ADD,
        WINHTTP_ADDREQ_FLAG_REPLACE, WINHTTP_DECOMPRESSION_FLAG_DEFLATE,
        WINHTTP_DECOMPRESSION_FLAG_GZIP, WINHTTP_FLAG_SECURE, WINHTTP_OPTION_DECOMPRESSION,
        WINHTTP_OPTION_SECURITY_FLAGS, WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE,
    };

    use super::{HttpError, HttpRequest, HttpResponse};

    struct Handle(*mut c_void);

    impl Handle {
        fn new(ptr: *mut c_void, ctx: &str) -> Result<Self, HttpError> {
            if ptr.is_null() {
                Err(HttpError {
                    message: format!("{ctx}: {}", windows::core::Error::from_win32()),
                })
            } else {
                Ok(Self(ptr))
            }
        }
    }

    impl Drop for Handle {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    let _ = WinHttpCloseHandle(self.0);
                }
            }
        }
    }

    fn to_wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    struct ParsedUrl {
        https: bool,
        host: String,
        port: u16,
        path: String,
    }

    fn parse_url(url: &str) -> Result<ParsedUrl, HttpError> {
        let (https, rest) = if let Some(r) = url.strip_prefix("https://") {
            (true, r)
        } else if let Some(r) = url.strip_prefix("http://") {
            (false, r)
        } else {
            return Err(HttpError {
                message: format!("Unsupported URL scheme: {url}"),
            });
        };

        let (authority, path) = match rest.find('/') {
            Some(idx) => (&rest[..idx], &rest[idx..]),
            None => (rest, "/"),
        };

        let (host, port) = if let Some(rest_v6) = authority.strip_prefix('[') {
            let Some(end_bracket) = rest_v6.find(']') else {
                return Err(HttpError {
                    message: format!("Malformed IPv6 host in URL: {url}"),
                });
            };
            let h = &authority[..=end_bracket + 1];
            let after = &rest_v6[end_bracket + 1..];
            let p = if let Some(port_str) = after.strip_prefix(':') {
                port_str.parse::<u16>().map_err(|_| HttpError {
                    message: format!("Invalid port in URL: {url}"),
                })?
            } else if after.is_empty() {
                if https { 443 } else { 80 }
            } else {
                return Err(HttpError {
                    message: format!("Invalid authority in URL: {url}"),
                });
            };
            (h, p)
        } else {
            match authority.rfind(':') {
                Some(idx) => {
                    let p = authority[idx + 1..].parse::<u16>().map_err(|_| HttpError {
                        message: format!("Invalid port in URL: {url}"),
                    })?;
                    (&authority[..idx], p)
                }
                None => (authority, if https { 443 } else { 80 }),
            }
        };

        if host.is_empty() {
            return Err(HttpError {
                message: format!("Missing host in URL: {url}"),
            });
        }

        Ok(ParsedUrl {
            https,
            host: host.to_string(),
            port,
            path: path.to_string(),
        })
    }

    fn is_loopback_host(host: &str) -> bool {
        host.eq_ignore_ascii_case("127.0.0.1")
            || host.eq_ignore_ascii_case("localhost")
            || host == "::1"
            || host == "[::1]"
    }

    pub fn send(req: &HttpRequest) -> Result<HttpResponse, HttpError> {
        let parsed = parse_url(&req.url)?;
        let ua = to_wide("AiUsageDock/1.0");
        let access_type = if req.bypass_proxy || is_loopback_host(&parsed.host) {
            WINHTTP_ACCESS_TYPE_NO_PROXY
        } else {
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY
        };

        let session = Handle::new(
            unsafe { WinHttpOpen(PCWSTR(ua.as_ptr()), access_type, PCWSTR::null(), PCWSTR::null(), 0) },
            "WinHttpOpen",
        )?;

        let timeout_ms = req.timeout.as_millis().clamp(500, 60_000) as i32;
        unsafe {
            let _ = WinHttpSetTimeouts(session.0, timeout_ms, timeout_ms, timeout_ms, timeout_ms);
        }

        let host_w = to_wide(&parsed.host);
        let connect = Handle::new(
            unsafe { WinHttpConnect(session.0, PCWSTR(host_w.as_ptr()), parsed.port, 0) },
            "WinHttpConnect",
        )?;

        let method_w = to_wide(&req.method);
        let path_w = to_wide(&parsed.path);
        let flags = if parsed.https { WINHTTP_FLAG_SECURE } else { Default::default() };

        let hreq = Handle::new(
            unsafe {
                WinHttpOpenRequest(
                    connect.0,
                    PCWSTR(method_w.as_ptr()),
                    PCWSTR(path_w.as_ptr()),
                    PCWSTR::null(),
                    PCWSTR::null(),
                    ptr::null(),
                    flags,
                )
            },
            "WinHttpOpenRequest",
        )?;

        // Automatic gzip/deflate decompression
        let decomp: u32 = WINHTTP_DECOMPRESSION_FLAG_GZIP | WINHTTP_DECOMPRESSION_FLAG_DEFLATE;
        let decomp_bytes = decomp.to_ne_bytes();
        unsafe {
            let _ = WinHttpSetOption(
                Some(hreq.0),
                WINHTTP_OPTION_DECOMPRESSION,
                Some(&decomp_bytes),
            );
        }

        // Loopback-only self-signed TLS relaxation (never for external hosts)
        if parsed.https && req.allow_loopback_insecure && is_loopback_host(&parsed.host) {
            let sec_flags: u32 = SECURITY_FLAG_IGNORE_UNKNOWN_CA
                | SECURITY_FLAG_IGNORE_CERT_CN_INVALID
                | SECURITY_FLAG_IGNORE_CERT_DATE_INVALID
                | SECURITY_FLAG_IGNORE_CERT_WRONG_USAGE;
            let sec_bytes = sec_flags.to_ne_bytes();
            unsafe {
                let _ = WinHttpSetOption(
                    Some(hreq.0),
                    WINHTTP_OPTION_SECURITY_FLAGS,
                    Some(&sec_bytes),
                );
            }
        }

        for (k, v) in &req.headers {
            let line = to_wide(&format!("{k}: {v}\r\n"));
            let _ = unsafe {
                WinHttpAddRequestHeaders(
                    hreq.0,
                    &line[..line.len() - 1],
                    WINHTTP_ADDREQ_FLAG_ADD | WINHTTP_ADDREQ_FLAG_REPLACE,
                )
            };
        }

        let body_bytes = req.body.as_deref().unwrap_or(&[]);
        let body_ptr = if body_bytes.is_empty() {
            None
        } else {
            Some(body_bytes.as_ptr() as *const c_void)
        };
        let body_len = body_bytes.len() as u32;

        unsafe {
            WinHttpSendRequest(
                hreq.0,
                None,
                body_ptr,
                body_len,
                body_len,
                0,
            )
            .map_err(|e| HttpError {
                message: format!("WinHttpSendRequest: {e}"),
            })?;

            WinHttpReceiveResponse(hreq.0, ptr::null_mut()).map_err(|e| HttpError {
                message: format!("WinHttpReceiveResponse: {e}"),
            })?;
        }

        let mut status_code: u32 = 0;
        let mut status_size = std::mem::size_of::<u32>() as u32;
        unsafe {
            WinHttpQueryHeaders(
                hreq.0,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                PCWSTR::null(),
                Some(&mut status_code as *mut u32 as *mut c_void),
                &mut status_size,
                ptr::null_mut(),
            )
            .map_err(|e| HttpError {
                message: format!("WinHttpQueryHeaders: {e}"),
            })?;
        }

        let mut out = Vec::new();
        loop {
            let mut avail: u32 = 0;
            unsafe {
                WinHttpQueryDataAvailable(hreq.0, &mut avail).map_err(|e| HttpError {
                    message: format!("WinHttpQueryDataAvailable: {e}"),
                })?;
            }
            if avail == 0 {
                break;
            }
            let start = out.len();
            out.resize(start + avail as usize, 0);
            let mut read: u32 = 0;
            unsafe {
                WinHttpReadData(
                    hreq.0,
                    out[start..].as_mut_ptr() as *mut c_void,
                    avail,
                    &mut read,
                )
                .map_err(|e| HttpError {
                    message: format!("WinHttpReadData: {e}"),
                })?;
            }
            out.truncate(start + read as usize);
            if read == 0 {
                break;
            }
        }

        Ok(HttpResponse {
            status: status_code as u16,
            body: String::from_utf8_lossy(&out).into_owned(),
        })
    }
}
