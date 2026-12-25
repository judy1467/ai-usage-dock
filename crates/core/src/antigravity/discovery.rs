use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;

use crate::http::{HttpRequest, HttpTransport, WinHttpTransport};

const STATUS_PATH: &str = "/exa.language_server_pb.LanguageServerService/GetUserStatus";
const STATUS_REQUEST_BODY: &str =
    r#"{"metadata":{"ideName":"antigravity","extensionName":"antigravity","ideVersion":"unknown","locale":"en"}}"#;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AntigravityEndpoint {
    pub process_id: u32,
    pub port: u16,
    pub csrf_token: String,
    pub scheme: String,
}

impl AntigravityEndpoint {
    pub fn new(process_id: u32, port: u16, csrf_token: impl Into<String>, scheme: &str) -> Self {
        let normalized = if scheme.eq_ignore_ascii_case("http") {
            "http"
        } else {
            "https"
        };
        Self {
            process_id,
            port,
            csrf_token: csrf_token.into(),
            scheme: normalized.to_string(),
        }
    }

    pub fn base_url(&self) -> String {
        let scheme = if self.scheme.eq_ignore_ascii_case("http") {
            "http"
        } else {
            "https"
        };
        format!("{scheme}://127.0.0.1:{}", self.port)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AntigravityDiscoveryResult {
    pub endpoint: Option<AntigravityEndpoint>,
    pub error_code: Option<String>,
    pub error_detail: Option<String>,
}

impl AntigravityDiscoveryResult {
    pub fn ok(endpoint: AntigravityEndpoint) -> Self {
        Self {
            endpoint: Some(endpoint),
            error_code: None,
            error_detail: None,
        }
    }

    pub fn err(code: impl Into<String>, detail: impl Into<String>) -> Self {
        Self {
            endpoint: None,
            error_code: Some(code.into()),
            error_detail: Some(detail.into()),
        }
    }

    pub fn is_success(&self) -> bool {
        self.endpoint.is_some()
    }
}

pub trait AntigravityDiscovery: Send + Sync {
    fn discover(&self) -> AntigravityDiscoveryResult;
}

type ProcessEnumFn = Box<dyn Fn() -> Vec<(u32, String)> + Send + Sync>;
type DaemonEnumFn = Box<dyn Fn() -> Vec<AntigravityEndpoint> + Send + Sync>;
type EndpointProbeFn = Box<dyn Fn(&str, u16, &str) -> bool + Send + Sync>;

pub struct AntigravityProcessDiscovery {
    process_enumerator: ProcessEnumFn,
    daemon_enumerator: Option<DaemonEnumFn>,
    endpoint_prober: EndpointProbeFn,
    uses_default_prober: bool,
}

impl Default for AntigravityProcessDiscovery {
    fn default() -> Self {
        Self::new(Arc::new(WinHttpTransport))
    }
}

impl AntigravityProcessDiscovery {
    pub fn new(transport: Arc<dyn HttpTransport>) -> Self {
        let prober: EndpointProbeFn = Box::new(move |scheme, port, token| {
            default_probe(transport.as_ref(), scheme, port, token)
        });
        Self {
            process_enumerator: Box::new(enumerate_language_server_processes),
            daemon_enumerator: Some(Box::new(enumerate_daemon_files)),
            endpoint_prober: prober,
            uses_default_prober: true,
        }
    }

    pub fn with_hooks(
        process_enumerator: ProcessEnumFn,
        endpoint_prober: EndpointProbeFn,
        daemon_enumerator: Option<DaemonEnumFn>,
    ) -> Self {
        Self {
            process_enumerator,
            daemon_enumerator,
            endpoint_prober,
            uses_default_prober: false,
        }
    }
}

impl AntigravityDiscovery for AntigravityProcessDiscovery {
    fn discover(&self) -> AntigravityDiscoveryResult {
        if let Some(daemon_enum) = &self.daemon_enumerator {
            for ep in daemon_enum() {
                if (self.endpoint_prober)(&ep.scheme, ep.port, &ep.csrf_token) {
                    return AntigravityDiscoveryResult::ok(ep);
                }
            }
        }

        let processes = (self.process_enumerator)();
        let mut candidates: Vec<u16> = Vec::new();
        let mut csrf_token: Option<String> = None;
        let mut process_id: u32 = 0;

        for (pid, cmdline) in processes {
            let Some(token) = extract_csrf_token(&cmdline) else {
                continue;
            };

            if csrf_token.is_none() {
                csrf_token = Some(token);
            }
            if process_id == 0 {
                process_id = pid;
            }

            candidates.extend(get_loopback_ports_for_process(pid));
        }

        if csrf_token.is_some() {
            if let Some(port) = try_read_main_log_port() {
                candidates.push(port);
            }
        }

        let Some(token) = csrf_token else {
            return AntigravityDiscoveryResult::err(
                "ls_not_found",
                "Antigravity language_server.exe not found.",
            );
        };

        if candidates.is_empty() {
            candidates.extend(1908u16..=1916u16);
        }

        let schemes: &[&str] = if self.uses_default_prober {
            &["https", "http"]
        } else {
            &["https"]
        };

        let mut seen = HashSet::new();
        for port in candidates {
            if port == 0 || !seen.insert(port) {
                continue;
            }
            for &scheme in schemes {
                if (self.endpoint_prober)(scheme, port, &token) {
                    return AntigravityDiscoveryResult::ok(AntigravityEndpoint::new(
                        process_id,
                        port,
                        token.clone(),
                        scheme,
                    ));
                }
            }
        }

        AntigravityDiscoveryResult::err("port_closed", "No responding Antigravity port.")
    }
}

pub fn extract_csrf_token(command_line: &str) -> Option<String> {
    if command_line.trim().is_empty() {
        return None;
    }

    let tokens: Vec<&str> = command_line.split_whitespace().collect();
    let has_app_data = tokens.windows(2).any(|w| {
        w[0].eq_ignore_ascii_case("--app_data_dir")
            && w[1].trim_matches('"').eq_ignore_ascii_case("antigravity")
    });
    if !has_app_data {
        return None;
    }

    for pair in tokens.windows(2) {
        if pair[0] == "--csrf_token" {
            let tok = pair[1].trim_matches('"');
            if !tok.is_empty() {
                return Some(tok.to_string());
            }
        }
    }
    None
}

pub fn extract_port_from_main_log(log_content: &str) -> Option<u16> {
    let mut last_port = None;
    for line in log_content.lines() {
        if let Some(idx) = line.find("Local:") {
            let after = line[idx + "Local:".len()..].trim_start();
            let rest = after
                .strip_prefix("https://127.0.0.1:")
                .or_else(|| after.strip_prefix("http://127.0.0.1:"));
            if let Some(rest) = rest {
                let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
                if let Ok(port) = digits.parse::<u16>() {
                    if port > 0 {
                        last_port = Some(port);
                    }
                }
            }
        }
    }
    last_port
}

pub fn parse_daemon_endpoints(json: &str) -> Vec<AntigravityEndpoint> {
    if json.trim().is_empty() {
        return Vec::new();
    }
    let Ok(root) = serde_json::from_str::<Value>(json) else {
        return Vec::new();
    };

    let Some(pid_i64) = root.get("pid").and_then(Value::as_i64) else {
        return Vec::new();
    };
    if pid_i64 <= 0 || pid_i64 > u32::MAX as i64 {
        return Vec::new();
    }
    let pid = pid_i64 as u32;

    let Some(token) = root
        .get("csrfToken")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    else {
        return Vec::new();
    };

    let mut endpoints = Vec::with_capacity(2);
    if let Some(p) = root.get("httpsPort").and_then(Value::as_i64) {
        if p > 0 && p <= 65535 {
            endpoints.push(AntigravityEndpoint::new(pid, p as u16, token, "https"));
        }
    }
    if let Some(p) = root.get("httpPort").and_then(Value::as_i64) {
        if p > 0 && p <= 65535 {
            endpoints.push(AntigravityEndpoint::new(pid, p as u16, token, "http"));
        }
    }

    endpoints
}

pub fn parse_daemon_json(json: &str) -> Option<AntigravityEndpoint> {
    parse_daemon_endpoints(json).into_iter().next()
}

fn default_probe(transport: &dyn HttpTransport, scheme: &str, port: u16, csrf_token: &str) -> bool {
    let normalized = if scheme.eq_ignore_ascii_case("http") {
        "http"
    } else {
        "https"
    };
    let mut headers = vec![
        ("Content-Type".to_string(), "application/json".to_string()),
        ("Connect-Protocol-Version".to_string(), "1".to_string()),
    ];
    if !csrf_token.is_empty() {
        headers.push(("x-codeium-csrf-token".to_string(), csrf_token.to_string()));
    }

    let req = HttpRequest {
        method: "POST".to_string(),
        url: format!("{normalized}://127.0.0.1:{port}{STATUS_PATH}"),
        headers,
        body: Some(STATUS_REQUEST_BODY.as_bytes().to_vec()),
        timeout: Duration::from_millis(2500),
        allow_loopback_insecure: normalized == "https",
        bypass_proxy: true,
    };

    matches!(transport.send(&req), Ok(resp) if resp.status == 200)
}

fn try_read_main_log_port() -> Option<u16> {
    let appdata = std::env::var_os("APPDATA")?;
    let path = PathBuf::from(appdata)
        .join("Antigravity")
        .join("logs")
        .join("main.log");
    let content = fs::read_to_string(path).ok()?;
    extract_port_from_main_log(&content)
}

fn enumerate_daemon_files() -> Vec<AntigravityEndpoint> {
    let alive_pids = find_language_server_pids();
    if alive_pids.is_empty() {
        return Vec::new();
    }

    let Some(profile) = std::env::var_os("USERPROFILE") else {
        return Vec::new();
    };
    let daemon_dir = PathBuf::from(profile)
        .join(".gemini")
        .join("antigravity")
        .join("daemon");
    let Ok(entries) = fs::read_dir(&daemon_dir) else {
        return Vec::new();
    };

    let mut files: Vec<(std::time::SystemTime, PathBuf)> = entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name();
            let name_str = name.to_string_lossy();
            if name_str.starts_with("hub_") && name_str.ends_with(".json") {
                let mtime = e
                    .metadata()
                    .and_then(|m| m.modified())
                    .unwrap_or(std::time::UNIX_EPOCH);
                Some((mtime, e.path()))
            } else {
                None
            }
        })
        .collect();

    files.sort_by_key(|a| std::cmp::Reverse(a.0));

    let mut results = Vec::new();
    for (_, path) in files {
        if let Ok(content) = fs::read_to_string(&path) {
            for ep in parse_daemon_endpoints(&content) {
                if alive_pids.contains(&ep.process_id) {
                    results.push(ep);
                }
            }
        }
    }

    results
}

#[cfg(windows)]
fn find_language_server_pids() -> HashSet<u32> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };

    let mut pids = HashSet::new();
    let Ok(snapshot) = (unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }) else {
        return pids;
    };

    let mut entry = PROCESSENTRY32W {
        dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };

    if unsafe { Process32FirstW(snapshot, &mut entry) }.is_ok() {
        loop {
            let len = entry
                .szExeFile
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(entry.szExeFile.len());
            let name = String::from_utf16_lossy(&entry.szExeFile[..len]);
            if name.eq_ignore_ascii_case("language_server.exe") {
                pids.insert(entry.th32ProcessID);
            }
            if unsafe { Process32NextW(snapshot, &mut entry) }.is_err() {
                break;
            }
        }
    }

    unsafe {
        let _ = CloseHandle(snapshot);
    }
    pids
}

#[cfg(not(windows))]
fn find_language_server_pids() -> HashSet<u32> {
    HashSet::new()
}

#[cfg(windows)]
fn enumerate_language_server_processes() -> Vec<(u32, String)> {
    let mut results = Vec::new();
    for pid in find_language_server_pids() {
        if let Some(cmd) = try_read_command_line(pid) {
            if !cmd.is_empty() {
                results.push((pid, cmd));
            }
        }
    }
    results
}

#[cfg(not(windows))]
fn enumerate_language_server_processes() -> Vec<(u32, String)> {
    Vec::new()
}

#[cfg(windows)]
fn try_read_command_line(pid: u32) -> Option<String> {
    use std::ffi::c_void;

    use windows::Win32::Foundation::{CloseHandle, HANDLE};
    use windows::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};

    struct HandleGuard(HANDLE);
    impl Drop for HandleGuard {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                unsafe {
                    let _ = CloseHandle(self.0);
                }
            }
        }
    }

    #[repr(C)]
    struct UnicodeString {
        length: u16,
        maximum_length: u16,
        buffer: *const u16,
    }

    #[link(name = "ntdll")]
    extern "system" {
        fn NtQueryInformationProcess(
            process_handle: HANDLE,
            process_information_class: i32,
            process_information: *mut c_void,
            process_information_length: u32,
            return_length: *mut u32,
        ) -> i32;
    }

    const PROCESS_COMMAND_LINE_INFORMATION: i32 = 60;
    const STATUS_INFO_LENGTH_MISMATCH: i32 = 0xC0000004u32 as i32;

    let handle = HandleGuard(
        unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?,
    );
    let mut size: u32 = 0x1000;
    let mut buf = vec![0u8; size as usize];
    let mut ret_len: u32 = 0;

    let mut status = unsafe {
        NtQueryInformationProcess(
            handle.0,
            PROCESS_COMMAND_LINE_INFORMATION,
            buf.as_mut_ptr() as *mut c_void,
            size,
            &mut ret_len,
        )
    };

    if status == STATUS_INFO_LENGTH_MISMATCH && ret_len > size {
        size = ret_len;
        buf.resize(size as usize, 0);
        status = unsafe {
            NtQueryInformationProcess(
                handle.0,
                PROCESS_COMMAND_LINE_INFORMATION,
                buf.as_mut_ptr() as *mut c_void,
                size,
                &mut ret_len,
            )
        };
    }

    if status != 0 || buf.len() < std::mem::size_of::<UnicodeString>() {
        return None;
    }

    let us = unsafe { std::ptr::read_unaligned(buf.as_ptr() as *const UnicodeString) };
    if us.buffer.is_null() || us.length < 2 || !us.length.is_multiple_of(2) {
        return None;
    }

    let buf_start = buf.as_ptr() as usize;
    let buf_end = buf_start + buf.len();
    let str_start = us.buffer as usize;
    let str_end = str_start.checked_add(us.length as usize)?;
    if str_start < buf_start || str_end > buf_end || !str_start.is_multiple_of(2) {
        return None;
    }

    let slice = unsafe { std::slice::from_raw_parts(us.buffer, (us.length / 2) as usize) };
    Some(String::from_utf16_lossy(slice))
}

#[cfg(windows)]
pub fn get_loopback_ports_for_process(pid: u32) -> Vec<u16> {
    use std::ffi::c_void;

    use windows::Win32::Foundation::ERROR_INSUFFICIENT_BUFFER;
    use windows::Win32::NetworkManagement::IpHelper::{
        GetExtendedTcpTable, MIB_TCPROW_OWNER_PID, TCP_TABLE_OWNER_PID_ALL,
    };
    use windows::Win32::Networking::WinSock::AF_INET;

    const LOOPBACK_ADDR: u32 = 0x0100_007F; // 127.0.0.1 in network byte order

    let mut size: u32 = 0;
    let status = unsafe {
        GetExtendedTcpTable(
            None,
            &mut size,
            false,
            AF_INET.0 as u32,
            TCP_TABLE_OWNER_PID_ALL,
            0,
        )
    };
    if (status != ERROR_INSUFFICIENT_BUFFER.0 && status != 0) || size < 4 {
        return Vec::new();
    }

    let mut buf = vec![0u8; size as usize];
    let status = unsafe {
        GetExtendedTcpTable(
            Some(buf.as_mut_ptr() as *mut c_void),
            &mut size,
            false,
            AF_INET.0 as u32,
            TCP_TABLE_OWNER_PID_ALL,
            0,
        )
    };
    if status != 0 || buf.len() < 4 {
        return Vec::new();
    }

    let count = u32::from_ne_bytes(buf[0..4].try_into().unwrap()) as usize;
    let row_size = std::mem::size_of::<MIB_TCPROW_OWNER_PID>();
    let mut ports = Vec::new();

    for i in 0..count {
        let offset = 4 + i * row_size;
        if offset + row_size > buf.len() {
            break;
        }
        let row = unsafe { std::ptr::read_unaligned(buf.as_ptr().add(offset) as *const MIB_TCPROW_OWNER_PID) };
        if row.dwOwningPid != pid || row.dwLocalAddr != LOOPBACK_ADDR {
            continue;
        }
        let bytes = row.dwLocalPort.to_ne_bytes();
        let port = ((bytes[0] as u16) << 8) | (bytes[1] as u16);
        if port > 0 {
            ports.push(port);
        }
    }

    ports.sort_unstable();
    ports.dedup();
    ports
}

#[cfg(not(windows))]
pub fn get_loopback_ports_for_process(_pid: u32) -> Vec<u16> {
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_daemon_json_valid_payload_returns_endpoint() {
        let json = r#"{
          "pid": 12128,
          "httpsPort": 1481,
          "httpPort": 1482,
          "lsVersion": "2.37.0",
          "csrfToken": "11111111-2222-3333-4444-555555555555"
        }"#;
        let ep = parse_daemon_json(json).unwrap();
        assert_eq!(ep.process_id, 12128);
        assert_eq!(ep.port, 1481);
        assert_eq!(ep.scheme, "https");
        assert_eq!(ep.base_url(), "https://127.0.0.1:1481");
        assert_eq!(ep.csrf_token, "11111111-2222-3333-4444-555555555555");
    }

    #[test]
    fn parse_daemon_json_http_only_returns_http_endpoint() {
        let json = r#"{
          "pid": 27412,
          "httpsPort": 0,
          "httpPort": 1594,
          "lsVersion": "2.42.0",
          "csrfToken": "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee",
          "subclientType": "hub"
        }"#;
        let ep = parse_daemon_json(json).unwrap();
        assert_eq!(ep.process_id, 27412);
        assert_eq!(ep.port, 1594);
        assert_eq!(ep.scheme, "http");
        assert_eq!(ep.base_url(), "http://127.0.0.1:1594");
    }

    #[test]
    fn parse_daemon_endpoints_both_ports_returns_https_then_http() {
        let json = r#"{"pid":12128,"httpsPort":1481,"httpPort":1482,"csrfToken":"tok"}"#;
        let eps = parse_daemon_endpoints(json);
        assert_eq!(eps.len(), 2);
        assert_eq!((eps[0].scheme.as_str(), eps[0].port), ("https", 1481));
        assert_eq!((eps[1].scheme.as_str(), eps[1].port), ("http", 1482));
    }

    #[test]
    fn parse_daemon_json_invalid_payloads_return_none() {
        for bad in [
            "",
            "{ bad json",
            r#"{"pid":0,"httpsPort":1481,"csrfToken":"abc"}"#,
            r#"{"pid":123,"httpsPort":70000,"csrfToken":"abc"}"#,
            r#"{"pid":123,"httpsPort":1481,"csrfToken":""}"#,
        ] {
            assert!(parse_daemon_json(bad).is_none(), "expected None for {bad}");
        }
    }

    #[test]
    fn discover_prefers_daemon_endpoint_when_probe_succeeds() {
        let daemon = AntigravityEndpoint::new(12128, 1481, "daemon-token", "https");
        let daemon_clone = daemon.clone();
        let discovery = AntigravityProcessDiscovery::with_hooks(
            Box::new(|| vec![(9999, "--app_data_dir antigravity --csrf_token legacy-token".into())]),
            Box::new(|_, port, token| port == 1481 && token == "daemon-token"),
            Some(Box::new(move || vec![daemon_clone.clone()])),
        );

        let result = discovery.discover();
        assert!(result.is_success());
        assert_eq!(result.endpoint.unwrap(), daemon);
    }

    #[test]
    fn discover_falls_back_to_command_line_when_daemon_probe_fails() {
        let discovery = AntigravityProcessDiscovery::with_hooks(
            Box::new(|| vec![(9999, "--app_data_dir antigravity --csrf_token legacy-token".into())]),
            Box::new(|_, _, token| token == "legacy-token"),
            Some(Box::new(|| vec![AntigravityEndpoint::new(12128, 1481, "stale-token", "https")])),
        );

        let result = discovery.discover();
        assert!(result.is_success());
        let ep = result.endpoint.unwrap();
        assert_eq!(ep.process_id, 9999);
        assert_eq!(ep.csrf_token, "legacy-token");
    }
}
