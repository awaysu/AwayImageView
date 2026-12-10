//! 使用者設定（語言）與 Windows 圖片關聯性。
//! 設定存在 %APPDATA%\AwayImageView\settings.ini。
//! 關聯性只寫入目前使用者（HKCU），不需要系統管理員權限。

use std::path::PathBuf;

use crate::i18n::Lang;

pub const PROG_ID: &str = "AwayImageView.Image";
pub const APP_REG_NAME: &str = "AwayImageView";

/// 可以設定關聯的副檔名
pub const ASSOC_EXTS: &[&str] = &[
    "jpg", "jpeg", "jfif", "png", "bmp", "gif", "tif", "tiff", "webp", "ico", "tga",
];

fn config_path() -> Option<PathBuf> {
    let base = std::env::var_os("APPDATA")?;
    Some(PathBuf::from(base).join("AwayImageView").join("settings.ini"))
}

pub fn load_lang() -> Lang {
    let text = config_path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .unwrap_or_default();
    for line in text.lines() {
        if let Some(v) = line.trim().strip_prefix("lang=") {
            return if v.trim() == "en" { Lang::En } else { Lang::Zh };
        }
    }
    Lang::Zh
}

pub fn save_lang(lang: Lang) -> std::io::Result<()> {
    let Some(path) = config_path() else {
        return Ok(());
    };
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let v = if lang == Lang::En { "en" } else { "zh" };
    std::fs::write(path, format!("lang={v}\n"))
}

/// 每個副檔名目前的狀態
#[derive(Clone, Copy, Default, PartialEq)]
pub struct AssocStatus {
    /// 本程式已登記在「開啟檔案」清單
    pub registered: bool,
    /// 本程式是目前的預設程式
    pub is_default: bool,
}

#[cfg(windows)]
mod imp {
    use super::*;
    use winreg::enums::{HKEY_CURRENT_USER, KEY_READ};
    use winreg::RegKey;

    fn hkcu() -> RegKey {
        RegKey::predef(HKEY_CURRENT_USER)
    }

    fn notify_shell() {
        use windows_sys::Win32::UI::Shell::{SHChangeNotify, SHCNE_ASSOCCHANGED, SHCNF_IDLIST};
        unsafe {
            SHChangeNotify(
                SHCNE_ASSOCCHANGED as i32,
                SHCNF_IDLIST,
                std::ptr::null(),
                std::ptr::null(),
            )
        };
    }

    pub fn status(ext: &str) -> AssocStatus {
        let cu = hkcu();
        let registered = cu
            .open_subkey_with_flags(format!("Software\\Classes\\.{ext}\\OpenWithProgids"), KEY_READ)
            .map(|k| k.get_raw_value(PROG_ID).is_ok())
            .unwrap_or(false);
        let is_default = cu
            .open_subkey_with_flags(
                format!(
                    "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\FileExts\\.{ext}\\UserChoice"
                ),
                KEY_READ,
            )
            .and_then(|k| k.get_value::<String, _>("ProgId"))
            .map(|p| p == PROG_ID || p.eq_ignore_ascii_case("Applications\\AwayImageView.exe"))
            .unwrap_or(false);
        AssocStatus {
            registered,
            is_default,
        }
    }

    /// 登記選取的副檔名、移除沒選的副檔名
    pub fn apply(selected: &[&str]) -> std::io::Result<()> {
        let cu = hkcu();
        let exe = std::env::current_exe()?;
        let exe = exe.to_string_lossy();

        if selected.is_empty() {
            return remove_all();
        }

        // ProgID：用本程式開啟
        let (prog, _) = cu.create_subkey(format!("Software\\Classes\\{PROG_ID}"))?;
        prog.set_value("", &"AwayImageView Image")?;
        let (icon, _) = prog.create_subkey("DefaultIcon")?;
        icon.set_value("", &format!("\"{exe}\",0"))?;
        let (cmd, _) = prog.create_subkey("shell\\open\\command")?;
        cmd.set_value("", &format!("\"{exe}\" \"%1\""))?;

        // 讓 Windows「預設應用程式」設定頁看得到本程式
        let (cap, _) = cu.create_subkey(format!("Software\\{APP_REG_NAME}\\Capabilities"))?;
        cap.set_value("ApplicationName", &"AwayImageView")?;
        cap.set_value("ApplicationDescription", &"AwayImageView image viewer")?;
        let _ = cap.delete_subkey_all("FileAssociations");
        let (fa, _) = cap.create_subkey("FileAssociations")?;
        let (reg_apps, _) = cu.create_subkey("Software\\RegisteredApplications")?;
        reg_apps.set_value(APP_REG_NAME, &format!("Software\\{APP_REG_NAME}\\Capabilities"))?;

        for ext in ASSOC_EXTS {
            let path = format!("Software\\Classes\\.{ext}\\OpenWithProgids");
            if selected.contains(ext) {
                let (k, _) = cu.create_subkey(&path)?;
                k.set_value(PROG_ID, &"")?;
                fa.set_value(format!(".{ext}"), &PROG_ID)?;
            } else if let Ok(k) = cu.open_subkey_with_flags(&path, winreg::enums::KEY_ALL_ACCESS) {
                let _ = k.delete_value(PROG_ID);
            }
        }
        notify_shell();
        Ok(())
    }

    /// 移除本程式寫入的所有關聯
    pub fn remove_all() -> std::io::Result<()> {
        let cu = hkcu();
        for ext in ASSOC_EXTS {
            let path = format!("Software\\Classes\\.{ext}\\OpenWithProgids");
            if let Ok(k) = cu.open_subkey_with_flags(&path, winreg::enums::KEY_ALL_ACCESS) {
                let _ = k.delete_value(PROG_ID);
            }
        }
        let _ = cu.delete_subkey_all(format!("Software\\Classes\\{PROG_ID}"));
        let _ = cu.delete_subkey_all(format!("Software\\{APP_REG_NAME}"));
        if let Ok(k) =
            cu.open_subkey_with_flags("Software\\RegisteredApplications", winreg::enums::KEY_ALL_ACCESS)
        {
            let _ = k.delete_value(APP_REG_NAME);
        }
        notify_shell();
        Ok(())
    }

    /// 開啟 Windows「預設應用程式」中本程式的設定頁
    pub fn open_default_apps_settings() {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::UI::Shell::ShellExecuteW;
        use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
        let wide = |s: &str| {
            std::ffi::OsStr::new(s)
                .encode_wide()
                .chain(std::iter::once(0))
                .collect::<Vec<u16>>()
        };
        let verb = wide("open");
        let uri = wide(&format!("ms-settings:defaultapps?registeredAppUser={APP_REG_NAME}"));
        unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                verb.as_ptr(),
                uri.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                SW_SHOWNORMAL,
            );
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use super::*;
    pub fn status(_ext: &str) -> AssocStatus {
        AssocStatus::default()
    }
    pub fn apply(_selected: &[&str]) -> std::io::Result<()> {
        Ok(())
    }
    pub fn remove_all() -> std::io::Result<()> {
        Ok(())
    }
    pub fn open_default_apps_settings() {}
}

pub use imp::{apply, open_default_apps_settings, remove_all, status};
