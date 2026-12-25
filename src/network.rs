//! Campus portal login/logout logic and Windows physical adapter selection.

use std::collections::HashMap;
use std::env;
use std::net::Ipv4Addr;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rand::Rng;
use regex::Regex;
use serde::Deserialize;
use serde_json::Value;

use crate::http_client::{DirectSession, InterfaceBinding, build_url_with_query};
use crate::settings::Profile;

pub const LOGIN_URL: &str = "http://10.17.8.18:801/eportal/portal/login";
pub const LOGIN_REFERER: &str = "http://10.17.8.18/";
pub const SELF_SERVICE: &str = "http://drcom.jxust.edu.cn:60001/Self";
pub const INTERNET_PROBE: &str = "http://www.gstatic.com/generate_204";
pub const WIFI_SSID: &str = "JXUST-WLAN";

const REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
const PROBE_TIMEOUT: Duration = Duration::from_secs(5);
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

const ADAPTER_QUERY: &str = r#"
$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [System.Text.UTF8Encoding]::new($false)
$profiles = @{}
Get-NetConnectionProfile -ErrorAction SilentlyContinue | ForEach-Object {
    $profiles[[int]$_.InterfaceIndex] = [string]$_.Name
}
$metrics = @{}
Get-NetIPInterface -AddressFamily IPv4 -ErrorAction SilentlyContinue | ForEach-Object {
    $metrics[[int]$_.InterfaceIndex] = [int]$_.InterfaceMetric
}
$addresses = @(Get-NetIPAddress -AddressFamily IPv4 -AddressState Preferred -Type Unicast -ErrorAction SilentlyContinue |
    Where-Object { -not $_.SkipAsSource -and $_.IPAddress -notlike '169.254.*' })
$adapters = @(foreach ($adapter in (Get-NetAdapter -Physical | Where-Object Status -eq 'Up')) {
    $index = [int]$adapter.ifIndex
    $address = $addresses | Where-Object InterfaceIndex -eq $index | Select-Object -First 1
    [PSCustomObject]@{
        index = $index
        type = [int]$adapter.InterfaceType
        guid = [string]$adapter.InterfaceGuid
        ip = [string]$address.IPAddress
        mac = ([string]$adapter.MacAddress).Replace('-', '')
        network = [string]$profiles[$index]
        metric = $metrics[$index]
    }
})
ConvertTo-Json -InputObject @($adapters | Sort-Object metric, index) -Compress
"#;

#[derive(Debug, Clone)]
pub struct CancelToken {
    inner: Arc<(Mutex<bool>, Condvar)>,
}

impl Default for CancelToken {
    fn default() -> Self {
        Self::new()
    }
}

impl CancelToken {
    pub fn new() -> Self {
        Self {
            inner: Arc::new((Mutex::new(false), Condvar::new())),
        }
    }

    pub fn cancel(&self) {
        let (lock, cvar) = &*self.inner;
        if let Ok(mut cancelled) = lock.lock() {
            *cancelled = true;
            cvar.notify_all();
        }
    }

    pub fn is_cancelled(&self) -> bool {
        let (lock, _) = &*self.inner;
        lock.lock().map(|g| *g).unwrap_or(true)
    }

    /// Waits up to `duration`, returning `true` if cancelled before timeout.
    pub fn wait(&self, duration: Duration) -> bool {
        let (lock, cvar) = &*self.inner;
        let Ok(guard) = lock.lock() else {
            return true;
        };
        if *guard {
            return true;
        }
        match cvar.wait_timeout_while(guard, duration, |cancelled| !*cancelled) {
            Ok((guard, _)) => *guard,
            Err(_) => true,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Adapter {
    pub index: u32,
    pub if_type: u32,
    pub guid: String,
    pub ip: Option<Ipv4Addr>,
    pub mac: String,
    pub network: String,
}

#[derive(Deserialize)]
struct RawAdapter {
    index: u32,
    #[serde(rename = "type")]
    if_type: u32,
    #[serde(default)]
    guid: String,
    #[serde(default)]
    ip: String,
    #[serde(default)]
    mac: String,
    #[serde(default)]
    network: String,
}

fn system32_path() -> PathBuf {
    let root = env::var_os("SystemRoot")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    root.join("System32")
}

fn run_hidden(program: &PathBuf, args: &[&str]) -> Result<Vec<u8>, String> {
    let output = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|error| error.to_string())?;
    if !output.status.success() {
        return Err(format!("Process exited with {}", output.status));
    }
    Ok(output.stdout)
}

fn query_adapters() -> Result<Vec<Adapter>, String> {
    let ps = system32_path()
        .join("WindowsPowerShell")
        .join("v1.0")
        .join("powershell.exe");
    let stdout = run_hidden(
        &ps,
        &["-NoLogo", "-NoProfile", "-NonInteractive", "-Command", ADAPTER_QUERY],
    )
    .map_err(|_| "无法读取 Windows 网卡信息。".to_owned())?;

    let text = String::from_utf8_lossy(&stdout);
    let trimmed = text.trim().trim_start_matches('\u{feff}');
    if trimmed.is_empty() || trimmed == "null" {
        return Ok(Vec::new());
    }

    let raw_list: Vec<RawAdapter> = if trimmed.starts_with('[') {
        serde_json::from_str(trimmed)
    } else {
        serde_json::from_str::<RawAdapter>(trimmed).map(|one| vec![one])
    }
    .map_err(|_| "无法读取 Windows 网卡信息。".to_owned())?;

    Ok(raw_list
        .into_iter()
        .map(|item| Adapter {
            index: item.index,
            if_type: item.if_type,
            guid: item
                .guid
                .trim_matches(|c| c == '{' || c == '}')
                .to_ascii_lowercase(),
            ip: item.ip.trim().parse::<Ipv4Addr>().ok(),
            mac: item.mac,
            network: item.network,
        })
        .collect())
}

fn campus_wifi_adapters(adapters: &[Adapter]) -> Vec<Adapter> {
    let wifi: Vec<&Adapter> = adapters.iter().filter(|a| a.if_type == 71).collect();
    if wifi.is_empty() {
        return Vec::new();
    }

    let netsh = system32_path().join("netsh.exe");
    let output = run_hidden(&netsh, &["wlan", "show", "interfaces"]).unwrap_or_default();
    let names = parse_wlan_ssids(&output);

    wifi.into_iter()
        .filter(|adapter| {
            names
                .get(&adapter.guid)
                .map(|ssid| ssid == WIFI_SSID)
                .unwrap_or_else(|| adapter.network == WIFI_SSID)
        })
        .cloned()
        .collect()
}

fn parse_wlan_ssids(output: &[u8]) -> HashMap<String, String> {
    let text = String::from_utf8_lossy(output);
    let guid_re =
        Regex::new(r"(?im)^[ \t]*GUID[ \t]*:[ \t]*\{?([0-9a-f-]{36})\}?").expect("valid regex");
    let ssid_re = Regex::new(r"(?im)^[ \t]*SSID[ \t]*:[ \t]*([^\r\n]+)").expect("valid regex");

    let mut result = HashMap::new();
    let matches: Vec<_> = guid_re.captures_iter(&text).collect();
    for (idx, cap) in matches.iter().enumerate() {
        let Some(full) = cap.get(0) else {
            continue;
        };
        let Some(guid_m) = cap.get(1) else {
            continue;
        };
        let section_start = full.end();
        let section_end = matches
            .get(idx + 1)
            .and_then(|next| next.get(0))
            .map(|m| m.start())
            .unwrap_or(text.len());
        if let Some(ssid_cap) = ssid_re.captures(&text[section_start..section_end])
            && let Some(ssid_m) = ssid_cap.get(1)
        {
            result.insert(
                guid_m.as_str().to_ascii_lowercase(),
                ssid_m.as_str().trim().to_owned(),
            );
        }
    }
    result
}

fn select_adapter(mode: &str, cancel: &CancelToken, log: &mut impl FnMut(String)) -> Option<Adapter> {
    let adapters = match query_adapters() {
        Ok(list) => list,
        Err(message) => {
            log(message);
            return None;
        }
    };
    if cancel.is_cancelled() {
        return None;
    }

    if mode == "ethernet" {
        let ethernet = adapters
            .into_iter()
            .find(|a| a.if_type == 6 && a.ip.is_some());
        if ethernet.is_none() {
            log("等待有线网卡获得 IPv4 地址，请检查网线连接。".into());
        }
        return ethernet;
    }

    let mut wifi = campus_wifi_adapters(&adapters);
    if cancel.is_cancelled() {
        return None;
    }
    if wifi.is_empty() {
        log(format!("正在连接 {WIFI_SSID}…"));
        let netsh = system32_path().join("netsh.exe");
        let name_arg = format!("name={WIFI_SSID}");
        let ssid_arg = format!("ssid={WIFI_SSID}");
        if run_hidden(&netsh, &["wlan", "connect", &name_arg, &ssid_arg]).is_err() {
            log(format!("请先在 Windows 的 Wi-Fi 设置中连接一次 {WIFI_SSID}。"));
            return None;
        }
        if cancel.wait(Duration::from_secs(3)) {
            return None;
        }
        match query_adapters() {
            Ok(refreshed) => wifi = campus_wifi_adapters(&refreshed),
            Err(message) => {
                log(message);
                return None;
            }
        }
    }

    let adapter = wifi.into_iter().find(|a| a.ip.is_some());
    if adapter.is_none() {
        log(format!("等待 {WIFI_SSID} 连接并获得 IPv4 地址。"));
    }
    adapter
}

fn json_message(map: &serde_json::Map<String, Value>) -> Option<String> {
    for key in ["msg", "message"] {
        if let Some(value) = map.get(key) {
            let text = match value {
                Value::Null => continue,
                Value::String(s) => s.trim().to_owned(),
                other => other.to_string().trim().to_owned(),
            };
            if !text.is_empty() {
                return Some(text);
            }
        }
    }
    None
}

pub fn describe_portal_response(body: &str) -> String {
    let Some(start) = body.find('{') else {
        let trimmed = body.trim();
        return if trimmed.is_empty() {
            "认证服务器返回了空响应。".into()
        } else {
            format!("认证服务器响应：{trimmed}")
        };
    };
    let Some(end) = body.rfind('}') else {
        return format!("认证服务器响应：{}", body.trim());
    };
    if end <= start {
        return format!("认证服务器响应：{}", body.trim());
    }

    let Ok(value) = serde_json::from_str::<Value>(&body[start..=end]) else {
        return format!("认证服务器响应：{}", body.trim());
    };
    let Some(map) = value.as_object() else {
        return format!("认证服务器响应：{value}");
    };

    let message = json_message(map).unwrap_or_else(|| value.to_string());
    let success = match map.get("result") {
        Some(Value::Number(n)) => n.as_i64() == Some(1),
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => {
            matches!(s.to_ascii_lowercase().as_str(), "1" | "success" | "true")
        }
        _ => false,
    };

    if success {
        format!("认证成功：{message}")
    } else {
        format!("认证结果：{message}")
    }
}

fn internet_available(session: &mut DirectSession) -> bool {
    session
        .get(INTERNET_PROBE, &[], PROBE_TIMEOUT, false)
        .map(|response| response.status == 204)
        .unwrap_or(false)
}

pub fn login_at(
    session: &mut DirectSession,
    login_url: &str,
    interface: &Adapter,
    profile: &Profile,
) -> String {
    let ip_text = interface.ip.map(|ip| ip.to_string()).unwrap_or_default();
    let portal_account = profile.portal_account();
    let random_v = rand::rng().random_range(1000..=9999).to_string();

    let params = [
        ("callback", "dr1003"),
        ("login_method", "1"),
        ("user_account", portal_account.as_str()),
        ("user_password", profile.password.as_str()),
        ("wlan_user_ip", ip_text.as_str()),
        ("wlan_user_ipv6", ""),
        ("wlan_user_mac", interface.mac.as_str()),
        ("wlan_ac_ip", ""),
        ("wlan_ac_name", ""),
        ("jsVersion", "4.1.3"),
        ("terminal_type", "1"),
        ("lang", "zh-cn"),
        ("v", random_v.as_str()),
    ];

    let Ok(url) = build_url_with_query(login_url, &params) else {
        return "无法构建校园网认证请求。".into();
    };

    let response = match session.get(&url, &[("Referer", LOGIN_REFERER)], REQUEST_TIMEOUT, false) {
        Ok(resp) => resp,
        Err(_) => return "无法连接校园网认证服务器，请检查所选网络。".into(),
    };
    if !(200..300).contains(&response.status) {
        return format!("校园网认证服务器返回 HTTP {}。", response.status);
    }
    describe_portal_response(&response.text())
}

pub fn monitor(
    profile: Profile,
    mode: String,
    interval_secs: u64,
    cancel: CancelToken,
    mut log: impl FnMut(String),
) {
    while !cancel.is_cancelled() {
        let adapter = select_adapter(&mode, &cancel, &mut log);
        if let Some(ref iface) = adapter
            && !cancel.is_cancelled()
            && let Some(ip) = iface.ip
        {
            let mut session = DirectSession::new(Some(InterfaceBinding {
                index: iface.index,
                ip,
            }));
            if internet_available(&mut session) {
                if !cancel.is_cancelled() {
                    log("网络已连通。".into());
                }
            } else if !cancel.is_cancelled() {
                log("网络暂不可用，正在进行校园网认证…".into());
                let result = login_at(&mut session, LOGIN_URL, iface, &profile);
                if !cancel.is_cancelled() {
                    log(result);
                }
            }
        }
        let wait_secs = if adapter.is_some() {
            interval_secs
        } else {
            interval_secs.min(10)
        };
        cancel.wait(Duration::from_secs(wait_secs));
    }
}

pub fn logout(profile: &Profile) -> String {
    logout_at(SELF_SERVICE, profile)
}

pub fn logout_at(self_service_base: &str, profile: &Profile) -> String {
    let mut session = DirectSession::new(None);
    session.set_default_header("User-Agent", "Mozilla/5.0");
    session.set_default_header("Accept-Language", "zh-CN,zh;q=0.9");

    let dashboard_referer = format!("{self_service_base}/dashboard");
    let dashboard_headers = [
        ("X-Requested-With", "XMLHttpRequest"),
        ("Referer", dashboard_referer.as_str()),
    ];

    let login_page_url = format!("{self_service_base}/login/");
    let page = match session.get(&login_page_url, &[], REQUEST_TIMEOUT, true) {
        Ok(resp) if (200..300).contains(&resp.status) => resp,
        _ => return "注销失败，请检查网络和账号密码后重试。".into(),
    };

    let checkcode_re =
        Regex::new(r#"(?i)name=["']checkcode["']\s+value=["']([^"']+)["']"#).expect("valid regex");
    let Some(checkcode) = checkcode_re
        .captures(&page.text())
        .and_then(|c| c.get(1))
        .map(|m| m.as_str().to_owned())
    else {
        return "无法读取注销页面，请确认校园网自服务可访问。".into();
    };

    let rand_t = rand::rng().random::<f64>().to_string();
    if let Ok(rc_url) =
        build_url_with_query(&format!("{self_service_base}/login/randomCode"), &[("t", &rand_t)])
    {
        let _ = session.get(&rc_url, &[], REQUEST_TIMEOUT, true);
    }

    let verify_referer = format!("{self_service_base}/login/?302=LI");
    let verify_url = format!("{self_service_base}/login/verify");
    let verification = session.post_form(
        &verify_url,
        &[
            ("checkcode", checkcode.as_str()),
            ("account", profile.account.as_str()),
            ("password", profile.password.as_str()),
            ("code", ""),
        ],
        &[("Referer", verify_referer.as_str())],
        REQUEST_TIMEOUT,
        false,
    );
    match verification {
        Ok(resp) if resp.status < 400 => {}
        _ => return "注销失败，请检查网络和账号密码后重试。".into(),
    }

    std::thread::sleep(Duration::from_millis(500));

    let t_online = rand::rng().random::<f64>().to_string();
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
        .to_string();
    let Ok(online_url) = build_url_with_query(
        &format!("{self_service_base}/dashboard/getOnlineList"),
        &[("t", &t_online), ("_", &now_ms)],
    ) else {
        return "注销失败，请检查网络和账号密码后重试。".into();
    };

    let online = match session.get(&online_url, &dashboard_headers, REQUEST_TIMEOUT, false) {
        Ok(resp) if resp.status == 200 => resp,
        _ => return "无法读取在线设备，请检查账号和密码。".into(),
    };

    let Ok(parsed_devices) = serde_json::from_str::<Value>(&online.text()) else {
        return "无法读取在线设备，请检查账号和密码。".into();
    };
    let devices = match parsed_devices {
        Value::Array(list) => list,
        Value::Object(ref map) => {
            if let Some(Value::Array(list)) = map.get("data").or_else(|| map.get("rows")) {
                list.clone()
            } else if let Some(msg) = json_message(map) {
                return format!("无法读取在线设备：{msg}");
            } else {
                return "无法读取在线设备，请检查账号和密码。".into();
            }
        }
        _ => return "无法读取在线设备，请检查账号和密码。".into(),
    };

    if devices.is_empty() {
        return "当前账号没有设备在线。".into();
    }

    let first = &devices[0];
    let session_id = match first.get("sessionId") {
        Some(Value::String(s)) if !s.is_empty() => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        _ => return "在线记录缺少会话编号，无法注销。".into(),
    };
    let device_ip = first
        .get("ip")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();

    std::thread::sleep(Duration::from_millis(500));

    let t_offline = rand::rng().random::<f64>().to_string();
    let Ok(offline_url) = build_url_with_query(
        &format!("{self_service_base}/dashboard/tooffline"),
        &[("t", &t_offline), ("sessionid", &session_id)],
    ) else {
        return "注销失败，请检查网络和账号密码后重试。".into();
    };

    let offline = match session.get(&offline_url, &dashboard_headers, REQUEST_TIMEOUT, false) {
        Ok(resp) => resp,
        Err(_) => return "注销失败，请检查网络和账号密码后重试。".into(),
    };
    if offline.status != 200 {
        return format!("注销失败，HTTP {}。", offline.status);
    }

    let offline_body = offline.text();
    let Ok(result) = serde_json::from_str::<Value>(&offline_body) else {
        return format!("注销结果：{}", offline_body.trim());
    };
    let Some(map) = result.as_object() else {
        return format!("注销结果：{}", offline_body.trim());
    };
    let message = json_message(map);
    if map.get("success").and_then(Value::as_bool) == Some(true) {
        if let Some(msg) = message {
            return format!("注销成功：{msg}");
        }
        return if device_ip.is_empty() {
            "注销成功，设备已断网。".into()
        } else {
            format!("注销成功，设备 {device_ip} 已断网。")
        };
    }

    format!(
        "注销失败：{}",
        message.unwrap_or_else(|| offline_body.trim().to_owned())
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::thread;

    #[test]
    fn describes_portal_json_responses() {
        assert_eq!(
            describe_portal_response(r#"dr1003({"result":1,"msg":"Portal协议认证成功！"})"#),
            "认证成功：Portal协议认证成功！"
        );
        assert_eq!(
            describe_portal_response(r#"dr1003({"result":0,"msg":"账号不存在","ret_code":1})"#),
            "认证结果：账号不存在"
        );
        assert_eq!(
            describe_portal_response(r#"dr1003({"result":0,"msg":"","message":"终端IP已经在线"})"#),
            "认证结果：终端IP已经在线"
        );
        assert_eq!(
            describe_portal_response("plain error"),
            "认证服务器响应：plain error"
        );
    }

    #[test]
    fn login_and_logout_against_mock_server() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = thread::spawn(move || {
            for _ in 0..6 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).unwrap();
                let req = String::from_utf8_lossy(&buf[..n]);
                let first_line = req.lines().next().unwrap_or("");

                let (status, ct, body) = if first_line.contains("/eportal/portal/login") {
                    (
                        "200 OK",
                        "text/javascript",
                        r#"dr1003({"result":0,"msg":"当前账号在线终端数已达上限","ret_code":1})"#,
                    )
                } else if first_line.contains("/Self/login/randomCode") {
                    ("200 OK", "text/plain", "ok")
                } else if first_line.contains("/Self/login/verify") {
                    ("302 Found", "text/plain", "")
                } else if first_line.contains("/Self/login/") {
                    (
                        "200 OK",
                        "text/html",
                        r#"<input name="checkcode" value="9876" />"#,
                    )
                } else if first_line.contains("/Self/dashboard/getOnlineList") {
                    (
                        "200 OK",
                        "application/json",
                        r#"[{"sessionId":"sid42","ip":"10.1.2.3"}]"#,
                    )
                } else {
                    (
                        "200 OK",
                        "application/json",
                        r#"{"success":true,"msg":"下线成功"}"#,
                    )
                };
                let bytes = body.as_bytes();
                let header = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: {ct}\r\nContent-Length: {}\r\n\r\n",
                    bytes.len()
                );
                stream.write_all(header.as_bytes()).unwrap();
                stream.write_all(bytes).unwrap();
            }
        });

        let profile = Profile::new("6120250984".into(), "pass".into(), "@unicom".into());
        let adapter = Adapter {
            index: 1,
            if_type: 71,
            guid: "guid".into(),
            ip: Some(Ipv4Addr::LOCALHOST),
            mac: "001122334455".into(),
            network: WIFI_SSID.into(),
        };
        let mut session = DirectSession::new(None);
        let login_res = login_at(
            &mut session,
            &format!("http://127.0.0.1:{port}/eportal/portal/login"),
            &adapter,
            &profile,
        );
        assert_eq!(login_res, "认证结果：当前账号在线终端数已达上限");

        let logout_res = logout_at(&format!("http://127.0.0.1:{port}/Self"), &profile);
        assert_eq!(logout_res, "注销成功：下线成功");

        server.join().unwrap();
    }
}
