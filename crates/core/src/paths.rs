//! XDG locations for QuickFind config, index, socket, and logs.

use std::fs;
use std::path::{Path, PathBuf};

use crate::error::{Error, Result};

pub fn home_dir() -> PathBuf {
    if let Some(value) = std::env::var_os("HOME") {
        if !value.is_empty() {
            return PathBuf::from(value);
        }
    }
    if let Some(dir) = home_from_passwd() {
        return dir;
    }
    PathBuf::from("/tmp")
}

pub fn config_dir() -> PathBuf {
    xdg_base("XDG_CONFIG_HOME", ".config").join("quickfind")
}

pub fn data_dir() -> PathBuf {
    xdg_base("XDG_DATA_HOME", ".local/share").join("quickfind")
}

pub fn state_dir() -> PathBuf {
    xdg_base("XDG_STATE_HOME", ".local/state").join("quickfind")
}

pub fn db_path() -> PathBuf {
    data_dir().join("index.sqlite")
}

pub fn config_path() -> PathBuf {
    config_dir().join("config.toml")
}

pub fn log_path() -> PathBuf {
    state_dir().join("daemon.log")
}

/// `$XDG_RUNTIME_DIR/quickfind.sock`, or `/tmp/quickfind-$uid/quickfind.sock`.
pub fn socket_path() -> PathBuf {
    if let Some(runtime) = std::env::var_os("XDG_RUNTIME_DIR") {
        if !runtime.is_empty() {
            return PathBuf::from(runtime).join("quickfind.sock");
        }
    }
    let uid = current_uid();
    PathBuf::from(format!("/tmp/quickfind-{uid}")).join("quickfind.sock")
}

/// Create config, data, and state directories with mode `0o700`.
pub fn ensure_app_dirs() -> Result<()> {
    ensure_private_dir(&config_dir())?;
    ensure_private_dir(&data_dir())?;
    ensure_private_dir(&state_dir())?;
    Ok(())
}

pub(crate) fn ensure_private_dir(path: &Path) -> Result<()> {
    if path.exists() && !path.is_dir() {
        return Err(Error::Msg(format!("{} is not a directory", path.display())));
    }
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() && !parent.exists() {
            fs::create_dir_all(parent)?;
        }
    }
    if !path.exists() {
        let mut builder = fs::DirBuilder::new();
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
        builder.create(path)?;
    }
    use std::os::unix::fs::PermissionsExt;
    let mut perms = fs::metadata(path)?.permissions();
    perms.set_mode(0o700);
    fs::set_permissions(path, perms)?;
    Ok(())
}

fn xdg_base(env_key: &str, fallback_join: &str) -> PathBuf {
    if let Some(value) = std::env::var_os(env_key) {
        if !value.is_empty() {
            return PathBuf::from(value);
        }
    }
    home_dir().join(fallback_join)
}

fn current_uid() -> u32 {
    unsafe { libc::geteuid() }
}

fn home_from_passwd() -> Option<PathBuf> {
    let mut buf = vec![0u8; 16 * 1024];
    let mut pwd = unsafe { std::mem::zeroed::<libc::passwd>() };
    let mut result: *mut libc::passwd = std::ptr::null_mut();
    let rc = unsafe {
        libc::getpwuid_r(
            libc::geteuid(),
            &mut pwd,
            buf.as_mut_ptr() as *mut libc::c_char,
            buf.len(),
            &mut result,
        )
    };
    if rc != 0 || result.is_null() || pwd.pw_dir.is_null() {
        return None;
    }
    let dir = unsafe { std::ffi::CStr::from_ptr(pwd.pw_dir) };
    let text = dir.to_str().ok()?;
    if text.is_empty() {
        None
    } else {
        Some(PathBuf::from(text))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_are_absolute_and_named() {
        assert!(config_dir().ends_with("quickfind"));
        assert!(data_dir().ends_with("quickfind"));
        assert!(state_dir().ends_with("quickfind"));
        assert!(db_path().ends_with("index.sqlite"));
        assert!(config_path().ends_with("config.toml"));
        assert!(log_path().ends_with("daemon.log"));
        assert!(socket_path().ends_with("quickfind.sock"));
        assert!(socket_path().is_absolute());
        assert!(!home_dir().as_os_str().is_empty());
    }
}
