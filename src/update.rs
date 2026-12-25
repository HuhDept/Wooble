//! Updates through Velopack: downloaded while the browser runs, installed after it closes.
//! A build that Velopack did not install has no `UpdateManager`, so it never goes to the network.

use std::path::{Path, PathBuf};

use velopack::{UpdateCheck, UpdateManager, sources::GithubSource};

const REPOSITORY: &str = "https://github.com/HuhDept/Wooble";

/// The path that the user's files are kept beside. An update replaces the whole `current` folder
/// of an installed Wooble, so there it is the folder above.
pub fn home_exe(exe: &Path) -> PathBuf {
    let is_current_folder = |folder: &Path| {
        folder.file_name().and_then(|n| n.to_str()).is_some_and(|n| {
            if cfg!(windows) {
                n.eq_ignore_ascii_case("current")
            } else {
                n == "current"
            }
        })
    };
    match (exe.parent(), exe.file_name()) {
        (Some(folder), Some(name)) if is_current_folder(folder) => match folder.parent() {
            Some(root) if root.join("Update.exe").is_file() => root.join(name),
            _ => exe.to_path_buf(),
        },
        _ => exe.to_path_buf(),
    }
}

fn manager() -> Option<UpdateManager> {
    // shortcut: every release so far is a pre-release, pass `false` after the first stable one.
    UpdateManager::new(GithubSource::new(REPOSITORY, None, true), None, None).ok()
}

/// shortcut: one check per start and no switch to turn it off, add a setting when someone needs it.
pub fn download_in_background() {
    std::thread::spawn(|| {
        let Some(manager) = manager() else { return };
        let result = manager.check_for_updates().and_then(|check| match check {
            UpdateCheck::UpdateAvailable(update) => manager.download_updates(&update, None),
            _ => Ok(()),
        });
        if let Err(error) = result {
            eprintln!("Warning: update failed: {error}");
        }
    });
}

/// Call last, when the browser is closing: the updater waits for this process to end.
/// Skips applying while another `wooble.exe` from the same install directory is still running
/// so closing the primary window does not terminate active `--private` or `--portable` windows.
pub fn apply_on_exit() {
    if has_other_running_instance() {
        return;
    }
    let Some(manager) = manager() else { return };
    if let Some(update) = manager.get_update_pending_restart()
        && let Err(error) = manager.wait_exit_then_apply_updates(update, true, false, [""; 0])
    {
        eprintln!("Warning: update failed: {error}");
    }
}

fn normalized_dir_key(path: &Path) -> String {
    let resolved = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let raw = resolved.to_string_lossy();
    let stripped = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
    if cfg!(windows) {
        stripped.replace('/', "\\").to_lowercase()
    } else {
        stripped.to_string()
    }
}

fn same_install_dir(a: &Path, b: &Path) -> bool {
    let Some(dir_a) = home_exe(a).parent().map(Path::to_path_buf) else {
        return false;
    };
    let Some(dir_b) = home_exe(b).parent().map(Path::to_path_buf) else {
        return false;
    };
    normalized_dir_key(&dir_a) == normalized_dir_key(&dir_b)
}

#[cfg(windows)]
fn has_other_running_instance() -> bool {
    use std::ffi::c_void;

    type Handle = *mut c_void;
    const INVALID_HANDLE_VALUE: Handle = (-1isize) as Handle;
    const TH32CS_SNAPPROCESS: u32 = 0x0000_0002;
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;

    #[repr(C)]
    struct ProcessEntry32W {
        dw_size: u32,
        cnt_usage: u32,
        th32_process_id: u32,
        th32_default_heap_id: usize,
        th32_module_id: u32,
        cnt_threads: u32,
        th32_parent_process_id: u32,
        pc_pri_class_base: i32,
        dw_flags: u32,
        sz_exe_file: [u16; 260],
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateToolhelp32Snapshot(dw_flags: u32, th32_process_id: u32) -> Handle;
        fn Process32FirstW(h_snapshot: Handle, lppe: *mut ProcessEntry32W) -> i32;
        fn Process32NextW(h_snapshot: Handle, lppe: *mut ProcessEntry32W) -> i32;
        fn OpenProcess(dw_desired_access: u32, b_inherit_handle: i32, dw_process_id: u32) -> Handle;
        fn QueryFullProcessImageNameW(
            h_process: Handle,
            dw_flags: u32,
            lp_exe_name: *mut u16,
            lpdw_size: *mut u32,
        ) -> i32;
        fn CloseHandle(h_object: Handle) -> i32;
    }

    let Ok(my_exe) = std::env::current_exe() else {
        return false;
    };
    let my_name = my_exe
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "wooble.exe".to_string());
    let my_pid = std::process::id();

    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
    if snapshot == INVALID_HANDLE_VALUE || snapshot.is_null() {
        return false;
    }

    let mut found_other = false;
    let mut entry = ProcessEntry32W {
        dw_size: std::mem::size_of::<ProcessEntry32W>() as u32,
        cnt_usage: 0,
        th32_process_id: 0,
        th32_default_heap_id: 0,
        th32_module_id: 0,
        cnt_threads: 0,
        th32_parent_process_id: 0,
        pc_pri_class_base: 0,
        dw_flags: 0,
        sz_exe_file: [0; 260],
    };

    if unsafe { Process32FirstW(snapshot, &mut entry) } != 0 {
        loop {
            if entry.th32_process_id != my_pid {
                let nul = entry
                    .sz_exe_file
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(entry.sz_exe_file.len());
                let exe_name = String::from_utf16_lossy(&entry.sz_exe_file[..nul]);
                if exe_name.eq_ignore_ascii_case(&my_name) {
                    let proc_handle = unsafe {
                        OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, entry.th32_process_id)
                    };
                    if !proc_handle.is_null() {
                        let mut buf = vec![0u16; 1024];
                        let mut len = buf.len() as u32;
                        let ok = unsafe {
                            QueryFullProcessImageNameW(proc_handle, 0, buf.as_mut_ptr(), &mut len)
                        };
                        unsafe {
                            CloseHandle(proc_handle);
                        }
                        if ok != 0 {
                            let other_path =
                                PathBuf::from(String::from_utf16_lossy(&buf[..len as usize]));
                            if same_install_dir(&my_exe, &other_path) {
                                found_other = true;
                                break;
                            }
                        }
                    }
                }
            }
            entry.dw_size = std::mem::size_of::<ProcessEntry32W>() as u32;
            if unsafe { Process32NextW(snapshot, &mut entry) } == 0 {
                break;
            }
        }
    }

    unsafe {
        CloseHandle(snapshot);
    }
    found_other
}

#[cfg(not(windows))]
fn has_other_running_instance() -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::{home_exe, same_install_dir};

    #[test]
    fn files_of_an_installed_wooble_are_kept_outside_the_replaced_folder() {
        let root = std::env::temp_dir().join(format!("wooble-home-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("current")).unwrap();
        let exe = root.join("current").join("wooble.exe");
        assert_eq!(home_exe(&exe), exe);
        std::fs::write(root.join("Update.exe"), "").unwrap();
        assert_eq!(home_exe(&exe), root.join("wooble.exe"));

        #[cfg(windows)]
        {
            let mixed_case = root.join("Current").join("wooble.exe");
            let upper_case = root.join("CURRENT").join("wooble.exe");
            assert_eq!(home_exe(&mixed_case), root.join("wooble.exe"));
            assert_eq!(home_exe(&upper_case), root.join("wooble.exe"));
            assert!(same_install_dir(&exe, &upper_case));
        }

        let _ = std::fs::remove_dir_all(root);
    }
}
