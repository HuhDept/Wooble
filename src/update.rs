//! Updates through Velopack: downloaded while the browser runs, installed after it closes.
//! A build that Velopack did not install has no `UpdateManager`, so it never goes to the network.

use std::path::{Path, PathBuf};

use velopack::{UpdateCheck, UpdateManager, sources::GithubSource};

const REPOSITORY: &str = "https://github.com/HuhDept/Wooble";

/// The path that the user's files are kept beside. An update replaces the whole `current` folder
/// of an installed Wooble, so there it is the folder above.
pub fn home_exe(exe: &Path) -> PathBuf {
    match (exe.parent(), exe.file_name()) {
        (Some(folder), Some(name)) if folder.ends_with("current") => match folder.parent() {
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
pub fn apply_on_exit() {
    let Some(manager) = manager() else { return };
    if let Some(update) = manager.get_update_pending_restart()
        && let Err(error) = manager.wait_exit_then_apply_updates(update, true, false, [""; 0])
    {
        eprintln!("Warning: update failed: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::home_exe;

    #[test]
    fn files_of_an_installed_wooble_are_kept_outside_the_replaced_folder() {
        let root = std::env::temp_dir().join(format!("wooble-home-{}", std::process::id()));
        std::fs::create_dir_all(root.join("current")).unwrap();
        let exe = root.join("current").join("wooble.exe");
        assert_eq!(home_exe(&exe), exe);
        std::fs::write(root.join("Update.exe"), "").unwrap();
        assert_eq!(home_exe(&exe), root.join("wooble.exe"));
        let _ = std::fs::remove_dir_all(root);
    }
}
