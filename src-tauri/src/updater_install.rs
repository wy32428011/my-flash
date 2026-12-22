//! Tauri 层的更新包安装启动逻辑。仅安装由 `Updater` 校验完成的本地包。

use std::path::Path;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use tauri::AppHandle;

use crate::engine::manager::Manager;
use crate::engine::updater::Updater;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct InstallOutcome {
    pub restarted: bool,
    pub message: String,
}

#[cfg(any(target_os = "windows", target_os = "linux"))]
fn schedule_exit(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        app.exit(0);
    });
}

#[cfg(target_os = "windows")]
fn launch_windows_installer(path: &Path) -> Result<(), String> {
    let is_msi = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("msi"));
    let mut cmd = if is_msi {
        let mut c = std::process::Command::new("msiexec");
        c.arg("/i").arg(path);
        c
    } else {
        std::process::Command::new(path)
    };
    cmd.spawn()
        .map(|_| ())
        .map_err(|e| format!("启动安装程序失败: {e}"))
}

#[cfg(target_os = "linux")]
fn set_executable(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mut perms = std::fs::metadata(path)?.permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(path, perms)
}

#[cfg(target_os = "linux")]
pub(crate) fn replace_appimage(downloaded: &Path, target: &Path) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;

    let parent = target.parent().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "AppImage 目标路径缺少父目录",
        )
    })?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp_path = parent.join(format!(
        ".my-flash-update-{}-{stamp}.tmp",
        std::process::id()
    ));

    let res = (|| -> std::io::Result<()> {
        let mut src = std::fs::File::open(downloaded)?;
        let mut dst = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)?;
        std::io::copy(&mut src, &mut dst)?;
        dst.flush()?;
        dst.sync_all()?;
        drop(dst);

        let mut perms = std::fs::metadata(&tmp_path)?.permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&tmp_path, perms)?;

        std::fs::rename(&tmp_path, target)?;
        Ok(())
    })();

    if res.is_err() {
        let _ = std::fs::remove_file(&tmp_path);
    }
    res
}

pub async fn install_downloaded_update(
    app: &AppHandle,
    manager: &Arc<Manager>,
    updater: &Updater,
) -> Result<InstallOutcome, String> {
    let (_info, path) = updater.ready_package_path().map_err(|e| e.to_string())?;
    install_platform(app, manager, &path).await
}

#[cfg(target_os = "windows")]
async fn install_platform(
    app: &AppHandle,
    manager: &Arc<Manager>,
    path: &Path,
) -> Result<InstallOutcome, String> {
    manager.shutdown().await;
    launch_windows_installer(path)?;
    schedule_exit(app.clone());
    Ok(InstallOutcome {
        restarted: true,
        message: "正在启动安装程序，应用即将退出...".into(),
    })
}

#[cfg(target_os = "macos")]
async fn install_platform(
    _app: &AppHandle,
    _manager: &Arc<Manager>,
    path: &Path,
) -> Result<InstallOutcome, String> {
    std::process::Command::new("open")
        .arg(path)
        .spawn()
        .map_err(|e| format!("打开安装包失败: {e}"))?;
    Ok(InstallOutcome {
        restarted: false,
        message: "已打开安装包，请将应用拖入「应用程序」文件夹完成更新".into(),
    })
}

#[cfg(target_os = "linux")]
async fn install_platform(
    app: &AppHandle,
    manager: &Arc<Manager>,
    path: &Path,
) -> Result<InstallOutcome, String> {
    use tauri_plugin_opener::OpenerExt;

    let is_appimage = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("appimage"));

    if let Some(target_os) = std::env::var_os("APPIMAGE").filter(|p| is_appimage && !p.is_empty()) {
        let target = std::path::PathBuf::from(target_os);
        replace_appimage(path, &target).map_err(|e| format!("替换 AppImage 失败: {e}"))?;
        manager.shutdown().await;
        std::process::Command::new(&target)
            .spawn()
            .map_err(|e| format!("重启应用失败: {e}"))?;
        schedule_exit(app.clone());
        return Ok(InstallOutcome {
            restarted: true,
            message: "更新已完成，应用正在重启...".into(),
        });
    }

    if is_appimage {
        set_executable(path).map_err(|e| format!("设置执行权限失败: {e}"))?;
    }
    if app
        .opener()
        .open_path(path.to_string_lossy(), None::<&str>)
        .is_err()
    {
        app.opener()
            .reveal_item_in_dir(path)
            .map_err(|e| format!("打开安装包失败: {e}"))?;
    }
    Ok(InstallOutcome {
        restarted: false,
        message: "已打开安装包，请按系统提示完成安装".into(),
    })
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn replace_appimage_overwrites_target_and_sets_executable() {
        let src_dir = tempfile::tempdir().unwrap();
        let dst_dir = tempfile::tempdir().unwrap();
        let downloaded = src_dir.path().join("my-flash_0.1.2_amd64.AppImage");
        let target = dst_dir.path().join("my-flash.AppImage");

        std::fs::write(&downloaded, b"new-appimage-content").unwrap();
        std::fs::write(&target, b"old-appimage-content").unwrap();

        replace_appimage(&downloaded, &target).unwrap();

        assert_eq!(std::fs::read(&target).unwrap(), b"new-appimage-content");
        let mode = std::fs::metadata(&target).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o755);
        // No leftover temp files in target dir
        let entries: Vec<_> = std::fs::read_dir(dst_dir.path())
            .unwrap()
            .collect::<std::result::Result<_, _>>()
            .unwrap();
        assert_eq!(entries.len(), 1);
    }
}
