//! Windows settings, DPAPI credential protection, startup registration, and Win32 helpers.

use std::collections::BTreeMap;
use std::env;
use std::ffi::OsStr;
use std::fs;
use std::io::{self, Write};
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::ptr;

use serde::{Deserialize, Serialize};
use tempfile::NamedTempFile;
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, ERROR_FILE_NOT_FOUND, GetLastError, HANDLE, LocalFree,
    SYSTEMTIME,
};
use windows_sys::Win32::Globalization::{MB_ERR_INVALID_CHARS, MultiByteToWideChar};
use windows_sys::Win32::Security::Cryptography::{
    CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
};
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ,
    RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
};
use windows_sys::Win32::System::SystemInformation::GetLocalTime;
use windows_sys::Win32::System::Threading::CreateMutexW;
use windows_sys::Win32::UI::Shell::ShellExecuteW;
use windows_sys::Win32::UI::WindowsAndMessaging::{MB_ICONINFORMATION, MB_OK, MessageBoxW, SW_SHOWNORMAL};

pub const CARRIERS: &[(&str, &str)] = &[
    ("@telecom", "电信"),
    ("@cmcc", "移动"),
    ("@unicom", "联通"),
    ("", "校园网"),
];
pub const DEFAULT_CARRIER: &str = "@unicom";

pub const CONNECTION_MODES: &[(&str, &str)] = &[("wifi", "无线"), ("ethernet", "有线")];
pub const DEFAULT_MODE: &str = "wifi";
pub const DEFAULT_INTERVAL: u64 = 600;
pub const MAX_INTERVAL: u64 = 4_294_967;

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const RUN_VALUE: &str = "CampusWLANTool";
const MUTEX_NAME: &str = r"Local\CampusWLANTool";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Profile {
    pub account: String,
    pub password: String,
    #[serde(default = "default_carrier")]
    pub carrier: String,
}

fn default_carrier() -> String {
    DEFAULT_CARRIER.to_owned()
}

impl Profile {
    pub fn new(account: String, password: String, carrier: String) -> Self {
        Self {
            account,
            password,
            carrier,
        }
    }

    pub fn portal_account(&self) -> String {
        format!("{}{}", self.account, self.carrier)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settings {
    pub profiles: BTreeMap<String, Profile>,
    pub last_account: String,
    pub mode: String,
    pub interval: u64,
}

impl Settings {
    pub fn with_mode(mode: &str) -> Self {
        Self {
            profiles: BTreeMap::new(),
            last_account: String::new(),
            mode: if is_valid_mode(mode) {
                mode.to_owned()
            } else {
                DEFAULT_MODE.to_owned()
            },
            interval: DEFAULT_INTERVAL,
        }
    }
}

#[derive(Serialize, Deserialize)]
struct StoredDocument {
    version: u32,
    profiles: Vec<Profile>,
    last_account: String,
    mode: String,
    interval: u64,
}

pub fn is_valid_carrier(carrier: &str) -> bool {
    CARRIERS.iter().any(|(key, _)| *key == carrier)
}

pub fn carrier_label(carrier: &str) -> &'static str {
    CARRIERS
        .iter()
        .find(|(key, _)| *key == carrier)
        .map(|(_, label)| *label)
        .unwrap_or("联通")
}

pub fn is_valid_mode(mode: &str) -> bool {
    CONNECTION_MODES.iter().any(|(key, _)| *key == mode)
}

pub fn mode_label(mode: &str) -> &'static str {
    CONNECTION_MODES
        .iter()
        .find(|(key, _)| *key == mode)
        .map(|(_, label)| *label)
        .unwrap_or("无线")
}

pub fn base_account(account: &str) -> String {
    let trimmed = account.trim();
    let lower = trimmed.to_ascii_lowercase();
    for (suffix, _) in CARRIERS {
        if !suffix.is_empty() && lower.ends_with(suffix) {
            return trimmed[..trimmed.len() - suffix.len()].trim().to_owned();
        }
    }
    trimmed.to_owned()
}

pub fn default_settings_path() -> PathBuf {
    let base = env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("CampusWLANTool").join("profiles.dat")
}

pub struct SettingsStore {
    path: PathBuf,
}

impl SettingsStore {
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    pub fn default_store() -> Self {
        Self::new(default_settings_path())
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn load(&self, default_mode: &str) -> io::Result<Settings> {
        let encrypted = match fs::read(&self.path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(Settings::with_mode(default_mode));
            }
            Err(error) => return Err(error),
        };

        let decrypted = dpapi_crypt(&encrypted, false)?;
        let document: StoredDocument = serde_json::from_slice(&decrypted)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        if document.version != 1 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Unsupported settings format",
            ));
        }

        let mut profiles = BTreeMap::new();
        for profile in document.profiles {
            if profile.account.is_empty()
                || profile.password.is_empty()
                || !is_valid_carrier(&profile.carrier)
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Invalid account profile",
                ));
            }
            profiles.insert(profile.account.clone(), profile);
        }

        if !((document.last_account.is_empty() || profiles.contains_key(&document.last_account))
            && is_valid_mode(&document.mode)
            && (1..=MAX_INTERVAL).contains(&document.interval))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Invalid saved settings",
            ));
        }

        Ok(Settings {
            profiles,
            last_account: document.last_account,
            mode: document.mode,
            interval: document.interval,
        })
    }

    pub fn save(&self, settings: &Settings) -> io::Result<()> {
        let document = StoredDocument {
            version: 1,
            profiles: settings.profiles.values().cloned().collect(),
            last_account: settings.last_account.clone(),
            mode: settings.mode.clone(),
            interval: settings.interval,
        };
        let plain = serde_json::to_vec(&document)
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
        let encrypted = dpapi_crypt(&plain, true)?;

        let parent = self
            .path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        fs::create_dir_all(parent)?;

        let mut temporary = NamedTempFile::new_in(parent)?;
        temporary.write_all(&encrypted)?;
        temporary.as_file().sync_all()?;
        temporary
            .persist(&self.path)
            .map_err(|error| error.error)?;
        Ok(())
    }
}

fn dpapi_crypt(data: &[u8], protect: bool) -> io::Result<Vec<u8>> {
    let mut input = data.to_vec();
    let source = CRYPT_INTEGER_BLOB {
        cbData: u32::try_from(input.len())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "Data too large"))?,
        pbData: if input.is_empty() {
            ptr::null_mut()
        } else {
            input.as_mut_ptr()
        },
    };
    let mut result = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: ptr::null_mut(),
    };

    // Omit CRYPTPROTECT_LOCAL_MACHINE to bind credentials to the current Windows user.
    let ok = unsafe {
        if protect {
            CryptProtectData(
                &source,
                ptr::null(),
                ptr::null(),
                ptr::null(),
                ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut result,
            )
        } else {
            CryptUnprotectData(
                &source,
                ptr::null_mut(),
                ptr::null(),
                ptr::null(),
                ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut result,
            )
        }
    };

    if ok == 0 {
        return Err(io::Error::last_os_error());
    }

    let output = unsafe {
        let slice = if result.cbData == 0 || result.pbData.is_null() {
            &[]
        } else {
            std::slice::from_raw_parts(result.pbData, result.cbData as usize)
        };
        let bytes = slice.to_vec();
        if !result.pbData.is_null() {
            LocalFree(result.pbData as *mut _);
        }
        bytes
    };
    Ok(output)
}

fn to_wide_null(text: impl AsRef<OsStr>) -> Vec<u16> {
    text.as_ref()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

pub fn startup_enabled() -> io::Result<bool> {
    let key_name = to_wide_null(RUN_KEY);
    let value_name = to_wide_null(RUN_VALUE);
    let mut key: HKEY = ptr::null_mut();

    let status = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            key_name.as_ptr(),
            0,
            KEY_QUERY_VALUE,
            &mut key,
        )
    };
    if status == ERROR_FILE_NOT_FOUND {
        return Ok(false);
    }
    if status != 0 {
        return Err(io::Error::from_raw_os_error(status as i32));
    }

    let mut data_type = 0u32;
    let mut byte_len = 0u32;
    let query = unsafe {
        RegQueryValueExW(
            key,
            value_name.as_ptr(),
            ptr::null(),
            &mut data_type,
            ptr::null_mut(),
            &mut byte_len,
        )
    };
    unsafe { RegCloseKey(key) };

    if query == ERROR_FILE_NOT_FOUND {
        return Ok(false);
    }
    if query != 0 {
        return Err(io::Error::from_raw_os_error(query as i32));
    }
    // REG_SZ includes at least the UTF-16 null terminator (2 bytes).
    Ok(byte_len > 2)
}

pub fn set_startup(enabled: bool) -> io::Result<()> {
    let key_name = to_wide_null(RUN_KEY);
    let value_name = to_wide_null(RUN_VALUE);

    if enabled {
        let exe = env::current_exe()?.canonicalize()?;
        let exe_text = exe.to_string_lossy();
        let clean_path = exe_text.strip_prefix(r"\\?\").unwrap_or(&exe_text);
        let command = format!("\"{clean_path}\"");
        let wide_command = to_wide_null(&command);

        let mut key: HKEY = ptr::null_mut();
        let status = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                key_name.as_ptr(),
                0,
                ptr::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_SET_VALUE,
                ptr::null(),
                &mut key,
                ptr::null_mut(),
            )
        };
        if status != 0 {
            return Err(io::Error::from_raw_os_error(status as i32));
        }

        let set_status = unsafe {
            RegSetValueExW(
                key,
                value_name.as_ptr(),
                0,
                REG_SZ,
                wide_command.as_ptr() as *const u8,
                (wide_command.len() * std::mem::size_of::<u16>()) as u32,
            )
        };
        unsafe { RegCloseKey(key) };
        if set_status != 0 {
            return Err(io::Error::from_raw_os_error(set_status as i32));
        }
    } else {
        let mut key: HKEY = ptr::null_mut();
        let status = unsafe {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                key_name.as_ptr(),
                0,
                KEY_SET_VALUE,
                &mut key,
            )
        };
        if status == ERROR_FILE_NOT_FOUND {
            return Ok(());
        }
        if status != 0 {
            return Err(io::Error::from_raw_os_error(status as i32));
        }

        let del_status = unsafe { RegDeleteValueW(key, value_name.as_ptr()) };
        unsafe { RegCloseKey(key) };
        if del_status != 0 && del_status != ERROR_FILE_NOT_FOUND {
            return Err(io::Error::from_raw_os_error(del_status as i32));
        }
    }
    Ok(())
}

pub struct SingleInstance {
    handle: HANDLE,
    acquired: bool,
}

impl SingleInstance {
    pub fn acquire() -> io::Result<Self> {
        let name = to_wide_null(MUTEX_NAME);
        let handle = unsafe { CreateMutexW(ptr::null(), 0, name.as_ptr()) };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        let error = unsafe { GetLastError() };
        Ok(Self {
            handle,
            acquired: error != ERROR_ALREADY_EXISTS,
        })
    }

    pub fn is_acquired(&self) -> bool {
        self.acquired
    }
}

impl Drop for SingleInstance {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe {
                CloseHandle(self.handle);
            }
            self.handle = ptr::null_mut();
        }
    }
}

pub fn show_info_dialog(title: &str, message: &str) {
    let wide_title = to_wide_null(title);
    let wide_message = to_wide_null(message);
    unsafe {
        MessageBoxW(
            ptr::null_mut(),
            wide_message.as_ptr(),
            wide_title.as_ptr(),
            MB_OK | MB_ICONINFORMATION,
        );
    }
}

pub fn open_url(url: &str) {
    let verb = to_wide_null("open");
    let target = to_wide_null(url);
    unsafe {
        ShellExecuteW(
            ptr::null_mut(),
            verb.as_ptr(),
            target.as_ptr(),
            ptr::null(),
            ptr::null(),
            SW_SHOWNORMAL,
        );
    }
}

pub fn local_timestamp() -> String {
    let mut time = SYSTEMTIME {
        wYear: 0,
        wMonth: 0,
        wDayOfWeek: 0,
        wDay: 0,
        wHour: 0,
        wMinute: 0,
        wSecond: 0,
        wMilliseconds: 0,
    };
    unsafe {
        GetLocalTime(&mut time);
    }
    format!("[{:02}:{:02}:{:02}] ", time.wHour, time.wMinute, time.wSecond)
}

fn decode_codepage(bytes: &[u8], codepage: u32, strict: bool) -> Option<String> {
    if bytes.is_empty() {
        return Some(String::new());
    }
    let len = i32::try_from(bytes.len()).ok()?;
    let flags = if strict { MB_ERR_INVALID_CHARS } else { 0 };
    let needed = unsafe {
        MultiByteToWideChar(
            codepage,
            flags,
            bytes.as_ptr(),
            len,
            ptr::null_mut(),
            0,
        )
    };
    if needed <= 0 {
        return None;
    }
    let mut wide = vec![0u16; needed as usize];
    let written = unsafe {
        MultiByteToWideChar(
            codepage,
            flags,
            bytes.as_ptr(),
            len,
            wide.as_mut_ptr(),
            needed,
        )
    };
    if written <= 0 {
        return None;
    }
    wide.truncate(written as usize);
    Some(String::from_utf16_lossy(&wide))
}

/// Decodes HTTP body bytes respecting explicit charset or auto-detecting UTF-8 / GB18030.
pub fn decode_http_body(bytes: &[u8], content_type: Option<&str>) -> String {
    if let Some(ct) = content_type {
        let lower = ct.to_ascii_lowercase();
        if let Some(pos) = lower.find("charset=") {
            let charset = lower[pos + 8..]
                .split(';')
                .next()
                .unwrap_or("")
                .trim()
                .trim_matches('"')
                .trim_matches('\'');
            if charset.contains("gb18030") || charset.contains("gbk") || charset.contains("gb2312")
            {
                if let Some(decoded) = decode_codepage(bytes, 54936, false)
                    .or_else(|| decode_codepage(bytes, 936, false))
                {
                    return decoded;
                }
            } else if charset.contains("utf-8") || charset.contains("utf8") {
                return String::from_utf8_lossy(bytes)
                    .trim_start_matches('\u{feff}')
                    .to_owned();
            }
        }
    }

    if let Ok(utf8) = std::str::from_utf8(bytes) {
        return utf8.trim_start_matches('\u{feff}').to_owned();
    }
    if let Some(gb) = decode_codepage(bytes, 54936, true)
        .or_else(|| decode_codepage(bytes, 936, true))
        .or_else(|| decode_codepage(bytes, 936, false))
    {
        return gb;
    }
    String::from_utf8_lossy(bytes).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_known_carrier_suffixes() {
        assert_eq!(base_account(" 6120250984@unicom "), "6120250984");
        assert_eq!(base_account("6120250984@TELECOM"), "6120250984");
        assert_eq!(base_account("6120250984@cmcc"), "6120250984");
        assert_eq!(base_account("6120250984"), "6120250984");
    }

    #[test]
    fn dpapi_roundtrip_and_store_save_load() {
        let dir = tempfile::tempdir().unwrap();
        let store = SettingsStore::new(dir.path().join("profiles.dat"));
        let mut settings = Settings::with_mode("wifi");
        let profile = Profile::new("6120250984".into(), "s3cr3t!".into(), "@unicom".into());
        settings.profiles.insert(profile.account.clone(), profile);
        settings.last_account = "6120250984".into();
        settings.interval = 300;

        store.save(&settings).unwrap();
        let loaded = store.load("ethernet").unwrap();
        assert_eq!(loaded, settings);
    }

    #[test]
    fn decodes_utf8_and_gbk_bodies() {
        let utf8 = "Portal协议认证成功！".as_bytes();
        assert_eq!(
            decode_http_body(utf8, Some("text/html")),
            "Portal协议认证成功！"
        );
        // "密码错误" in GBK: C3 DC C2 EB B4 ED CE F3
        let gbk = [0xC3u8, 0xDC, 0xC2, 0xEB, 0xB4, 0xED, 0xCE, 0xF3];
        assert_eq!(decode_http_body(&gbk, Some("text/html")), "密码错误");
    }
}
