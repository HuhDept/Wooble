//! Per-user Windows Default Browser registration (`HKCU`, no administrator privileges required).
//!
//! Registers Wooble under `HKCU\Software\Clients\StartMenuInternet\Wooble`,
//! `HKCU\Software\RegisteredApplications`, and `HKCU\Software\Classes\Wooble{HTML,URL}`,
//! notifies Explorer via `SHChangeNotify`, and opens Windows Default Apps settings so the
//! user can set Wooble as default in one click.

/// Check whether Wooble is already registered as a browser handler in the current user's registry
/// and points to the current executable path.
pub fn is_registered() -> bool {
    #[cfg(windows)]
    {
        let Ok(exe) = std::env::current_exe() else {
            return false;
        };
        let exe_str = exe.to_string_lossy();
        if !win_reg::key_exists(r"Software\Clients\StartMenuInternet\Wooble\Capabilities") {
            return false;
        }
        let url_cmd = win_reg::get_sz(r"Software\Classes\WoobleURL\shell\open\command", None);
        let start_cmd = win_reg::get_sz(
            r"Software\Clients\StartMenuInternet\Wooble\shell\open\command",
            None,
        );
        url_cmd
            .as_deref()
            .is_some_and(|cmd| command_references_exe(cmd, &exe_str))
            && start_cmd
                .as_deref()
                .is_some_and(|cmd| command_references_exe(cmd, &exe_str))
    }
    #[cfg(not(windows))]
    {
        false
    }
}

fn open_command_for_exe(exe_path: &str) -> String {
    format!("\"{exe_path}\" -- \"%1\"")
}

fn command_references_exe(command: &str, exe_path: &str) -> bool {
    let trimmed = command.trim_start();
    let registered_exe = if let Some(rest) = trimmed.strip_prefix('"') {
        let Some(end) = rest.find('"') else {
            return false;
        };
        &rest[..end]
    } else {
        trimmed.split_whitespace().next().unwrap_or("")
    };
    if registered_exe.is_empty() {
        return false;
    }
    #[cfg(windows)]
    {
        registered_exe.eq_ignore_ascii_case(exe_path)
    }
    #[cfg(not(windows))]
    {
        registered_exe == exe_path
    }
}

/// Register the current `wooble.exe` binary as a selectable Windows web browser (HKCU, no UAC).
pub fn register_current_exe() -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|err| format!("Cannot locate executable: {err}"))?;
    let exe_str = exe.to_string_lossy();
    register_for_exe(&exe_str)
}

/// Register Wooble for a given executable path and open Windows Default Apps settings.
pub fn register_and_open_settings() -> Result<(), String> {
    register_current_exe()?;
    open_default_apps_settings()?;
    Ok(())
}

/// Open the OS Default Apps settings UI.
pub fn open_default_apps_settings() -> Result<(), String> {
    #[cfg(windows)]
    {
        win_reg::open_ms_settings_default_apps()
    }
    #[cfg(not(windows))]
    {
        Err("Default browser registration is currently supported on Windows only".into())
    }
}

fn register_for_exe(exe_path: &str) -> Result<(), String> {
    #[cfg(windows)]
    {
        let open_cmd = open_command_for_exe(exe_path);
        let launch_cmd = format!("\"{exe_path}\"");
        let icon_val = format!("\"{exe_path}\",0");

        // 1. ProgID for HTML/SVG/XHTML documents
        win_reg::set_sz(r"Software\Classes\WoobleHTML", None, "Wooble Web Document")?;
        win_reg::set_sz(r"Software\Classes\WoobleHTML\DefaultIcon", None, &icon_val)?;
        win_reg::set_sz(
            r"Software\Classes\WoobleHTML\shell\open\command",
            None,
            &open_cmd,
        )?;

        // 2. ProgID for HTTP / HTTPS URLs
        win_reg::set_sz(r"Software\Classes\WoobleURL", None, "Wooble Web Link")?;
        win_reg::set_sz(r"Software\Classes\WoobleURL", Some("URL Protocol"), "")?;
        win_reg::set_sz(r"Software\Classes\WoobleURL\DefaultIcon", None, &icon_val)?;
        win_reg::set_sz(
            r"Software\Classes\WoobleURL\shell\open\command",
            None,
            &open_cmd,
        )?;

        // 3. StartMenuInternet client registration & Capabilities
        let base = r"Software\Clients\StartMenuInternet\Wooble";
        win_reg::set_sz(base, None, "Wooble Browser")?;
        win_reg::set_sz(&format!(r"{base}\DefaultIcon"), None, &icon_val)?;
        win_reg::set_sz(&format!(r"{base}\shell\open\command"), None, &launch_cmd)?;

        let caps = format!(r"{base}\Capabilities");
        win_reg::set_sz(&caps, Some("ApplicationName"), "Wooble Browser")?;
        win_reg::set_sz(
            &caps,
            Some("ApplicationDescription"),
            "Lightweight native Rust + Servo web browser with tab hibernation and Wooble Lang.",
        )?;
        win_reg::set_sz(&caps, Some("ApplicationIcon"), &icon_val)?;

        let file_assoc = format!(r"{caps}\FileAssociations");
        for ext in [".htm", ".html", ".shtml", ".svg", ".xht", ".xhtml"] {
            win_reg::set_sz(&file_assoc, Some(ext), "WoobleHTML")?;
        }

        let url_assoc = format!(r"{caps}\URLAssociations");
        win_reg::set_sz(&url_assoc, Some("http"), "WoobleURL")?;
        win_reg::set_sz(&url_assoc, Some("https"), "WoobleURL")?;

        win_reg::set_sz(
            &format!(r"{caps}\Startmenu"),
            Some("StartMenuInternet"),
            "Wooble",
        )?;

        // 4. Register application capabilities path with Windows Shell
        win_reg::set_sz(
            r"Software\RegisteredApplications",
            Some("Wooble"),
            r"Software\Clients\StartMenuInternet\Wooble\Capabilities",
        )?;

        win_reg::notify_assoc_changed();
        Ok(())
    }
    #[cfg(not(windows))]
    {
        let _ = exe_path;
        Err("Default browser registration is currently supported on Windows only".into())
    }
}

#[cfg(windows)]
mod win_reg {
    use std::ffi::c_void;
    use std::ptr;

    type HKey = *mut c_void;
    const HKEY_CURRENT_USER: HKey = 0x8000_0001usize as HKey;
    const KEY_READ: u32 = 0x0002_0019;
    const KEY_WRITE: u32 = 0x0002_0006;
    const REG_OPTION_NON_VOLATILE: u32 = 0;
    const REG_SZ: u32 = 1;
    const ERROR_SUCCESS: i32 = 0;
    const SHCNE_ASSOCCHANGED: i32 = 0x0800_0000;
    const SHCNF_IDLIST: u32 = 0x0000;
    const SW_SHOWNORMAL: i32 = 1;

    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn RegCreateKeyExW(
            h_key: HKey,
            lp_sub_key: *const u16,
            reserved: u32,
            lp_class: *const u16,
            dw_options: u32,
            sam_desired: u32,
            lp_security_attributes: *const c_void,
            phk_result: *mut HKey,
            lpdw_disposition: *mut u32,
        ) -> i32;
        fn RegOpenKeyExW(
            h_key: HKey,
            lp_sub_key: *const u16,
            ul_options: u32,
            sam_desired: u32,
            phk_result: *mut HKey,
        ) -> i32;
        fn RegSetValueExW(
            h_key: HKey,
            lp_value_name: *const u16,
            reserved: u32,
            dw_type: u32,
            lp_data: *const u8,
            cb_data: u32,
        ) -> i32;
        fn RegQueryValueExW(
            h_key: HKey,
            lp_value_name: *const u16,
            lp_reserved: *mut u32,
            lp_type: *mut u32,
            lp_data: *mut u8,
            lpcb_data: *mut u32,
        ) -> i32;
        fn RegCloseKey(h_key: HKey) -> i32;
    }

    #[link(name = "shell32")]
    unsafe extern "system" {
        fn SHChangeNotify(
            w_event_id: i32,
            u_flags: u32,
            dw_item1: *const c_void,
            dw_item2: *const c_void,
        );
        fn ShellExecuteW(
            hwnd: *mut c_void,
            lp_operation: *const u16,
            lp_file: *const u16,
            lp_parameters: *const u16,
            lp_directory: *const u16,
            n_show_cmd: i32,
        ) -> isize;
    }

    fn wide_nul(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub fn key_exists(sub_key: &str) -> bool {
        let sub = wide_nul(sub_key);
        let mut handle: HKey = ptr::null_mut();
        let status = unsafe {
            RegOpenKeyExW(HKEY_CURRENT_USER, sub.as_ptr(), 0, KEY_READ, &mut handle)
        };
        if status == ERROR_SUCCESS {
            unsafe {
                RegCloseKey(handle);
            }
            true
        } else {
            false
        }
    }

    pub fn get_sz(sub_key: &str, value_name: Option<&str>) -> Option<String> {
        let sub = wide_nul(sub_key);
        let mut handle: HKey = ptr::null_mut();
        let status = unsafe {
            RegOpenKeyExW(HKEY_CURRENT_USER, sub.as_ptr(), 0, KEY_READ, &mut handle)
        };
        if status != ERROR_SUCCESS {
            return None;
        }
        let name_wide = value_name.map(wide_nul);
        let name_ptr = name_wide.as_ref().map_or(ptr::null(), |v| v.as_ptr());
        let mut reg_type: u32 = 0;
        let mut byte_len: u32 = 0;
        let query_len = unsafe {
            RegQueryValueExW(
                handle,
                name_ptr,
                ptr::null_mut(),
                &mut reg_type,
                ptr::null_mut(),
                &mut byte_len,
            )
        };
        if query_len != ERROR_SUCCESS || reg_type != REG_SZ || byte_len == 0 {
            unsafe {
                RegCloseKey(handle);
            }
            return None;
        }
        let mut wide = vec![0u16; (byte_len as usize).div_ceil(2)];
        let query_data = unsafe {
            RegQueryValueExW(
                handle,
                name_ptr,
                ptr::null_mut(),
                &mut reg_type,
                wide.as_mut_ptr() as *mut u8,
                &mut byte_len,
            )
        };
        unsafe {
            RegCloseKey(handle);
        }
        if query_data != ERROR_SUCCESS || reg_type != REG_SZ {
            return None;
        }
        let u16_len = (byte_len as usize) / 2;
        wide.truncate(u16_len);
        while wide.last() == Some(&0) {
            wide.pop();
        }
        Some(String::from_utf16_lossy(&wide))
    }

    pub fn set_sz(sub_key: &str, value_name: Option<&str>, data: &str) -> Result<(), String> {
        let sub = wide_nul(sub_key);
        let mut handle: HKey = ptr::null_mut();
        let status = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                sub.as_ptr(),
                0,
                ptr::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_WRITE,
                ptr::null(),
                &mut handle,
                ptr::null_mut(),
            )
        };
        if status != ERROR_SUCCESS {
            return Err(format!("RegCreateKeyExW({sub_key}) failed with code {status}"));
        }

        let name_wide = value_name.map(wide_nul);
        let name_ptr = name_wide.as_ref().map_or(ptr::null(), |v| v.as_ptr());
        let data_wide = wide_nul(data);
        let byte_len = (data_wide.len() * std::mem::size_of::<u16>()) as u32;

        let set_status = unsafe {
            RegSetValueExW(
                handle,
                name_ptr,
                0,
                REG_SZ,
                data_wide.as_ptr() as *const u8,
                byte_len,
            )
        };
        unsafe {
            RegCloseKey(handle);
        }
        if set_status != ERROR_SUCCESS {
            return Err(format!(
                "RegSetValueExW({sub_key}) failed with code {set_status}"
            ));
        }
        Ok(())
    }

    pub fn notify_assoc_changed() {
        unsafe {
            SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, ptr::null(), ptr::null());
        }
    }

    pub fn open_ms_settings_default_apps() -> Result<(), String> {
        let verb = wide_nul("open");
        let target = wide_nul("ms-settings:defaultapps");
        let code = unsafe {
            ShellExecuteW(
                ptr::null_mut(),
                verb.as_ptr(),
                target.as_ptr(),
                ptr::null(),
                ptr::null(),
                SW_SHOWNORMAL,
            )
        };
        if code > 32 {
            Ok(())
        } else {
            Err(format!(
                "Could not open Windows Default Apps settings (ShellExecuteW code {code})"
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_command_uses_end_of_options_separator() {
        assert_eq!(
            open_command_for_exe(r"C:\Program Files\Wooble\wooble.exe"),
            r#""C:\Program Files\Wooble\wooble.exe" -- "%1""#
        );
    }

    #[test]
    fn command_references_exe_verifies_exact_executable_path() {
        let exe = r"C:\Program Files\Wooble\wooble.exe";
        assert!(command_references_exe(&open_command_for_exe(exe), exe));
        assert!(command_references_exe(&format!("\"{exe}\""), exe));
        assert!(!command_references_exe(
            r#""C:\Other\wooble.exe" -- "%1""#,
            exe
        ));
        assert!(!command_references_exe("", exe));
        assert!(!command_references_exe("\"unterminated", exe));

        #[cfg(windows)]
        assert!(command_references_exe(
            r#""c:\program files\wooble\WOOBLE.EXE" -- "%1""#,
            exe
        ));
    }
}
