#[cfg(any(target_os = "linux", target_os = "macos"))]
use anyhow::Context;
use anyhow::{Result, ensure};
use serde::Serialize;
use std::{fs, path::Path};

#[derive(Serialize)]
pub(crate) struct Properties {
    kind: String,
    size: u64,
    readonly: bool,
    created_at: Option<String>,
    modified_at: Option<String>,
    accessed_at: Option<String>,
    link_target: Option<String>,
    mode: Option<u32>,
    uid: Option<u32>,
    gid: Option<u32>,
    hard_links: Option<u64>,
    acl_format: Option<String>,
    acl: Option<String>,
    acl_error: Option<String>,
}

fn time(value: std::io::Result<std::time::SystemTime>) -> Option<String> {
    value
        .ok()
        .map(|value| chrono::DateTime::<chrono::Utc>::from(value).to_rfc3339())
}

pub(crate) fn properties(path: &Path) -> Result<Properties> {
    let metadata = fs::symlink_metadata(path)?;
    let link = metadata.file_type().is_symlink();
    let mut result = Properties {
        kind: if link {
            "symlink"
        } else if metadata.is_dir() {
            "directory"
        } else {
            "file"
        }
        .into(),
        size: metadata.len(),
        readonly: metadata.permissions().readonly(),
        created_at: time(metadata.created()),
        modified_at: time(metadata.modified()),
        accessed_at: time(metadata.accessed()),
        link_target: if link {
            Some(fs::read_link(path)?.to_string_lossy().into_owned())
        } else {
            None
        },
        mode: None,
        uid: None,
        gid: None,
        hard_links: None,
        acl_format: None,
        acl: None,
        acl_error: None,
    };
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        result.mode = Some(metadata.mode() & 0o7777);
        result.uid = Some(metadata.uid());
        result.gid = Some(metadata.gid());
        result.hard_links = Some(metadata.nlink());
    }
    #[cfg(windows)]
    if !link && metadata.is_file() {
        result.hard_links = fs::File::open(path)
            .and_then(|file| crate::file_metadata::hard_link_count(&file))
            .ok();
    }
    if !link {
        match read_acl(path) {
            Ok((format, acl)) => {
                result.acl_format = Some(format.into());
                result.acl = Some(acl);
            }
            Err(error) => result.acl_error = Some(format!("{error:#}")),
        }
    }
    Ok(result)
}

pub(crate) fn set_permissions(
    path: &Path,
    readonly: Option<bool>,
    mode: Option<u32>,
    acl: Option<&str>,
) -> Result<()> {
    ensure!(
        crate::file_manager::ordinary(&fs::symlink_metadata(path)?),
        "不能修改符号链接或特殊文件的权限"
    );
    // Apply one permission change at a time to avoid partial updates.
    ensure!(
        usize::from(readonly.is_some()) + usize::from(mode.is_some()) + usize::from(acl.is_some())
            == 1,
        "每次请选择一种权限修改方式"
    );
    if let Some(acl) = acl {
        ensure!(
            acl.len() <= 64 * 1024 && !acl.contains('\0'),
            "访问控制列表无效或过长"
        );
        return write_acl(path, acl);
    }
    let mut permissions = fs::metadata(path)?.permissions();
    if let Some(mode) = mode {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            ensure!(mode <= 0o7777, "Unix 权限必须为四位以内的八进制数");
            permissions.set_mode(mode);
        }
        #[cfg(not(unix))]
        {
            let _ = mode;
            anyhow::bail!("当前系统不支持 Unix 权限位");
        }
    }
    if let Some(readonly) = readonly {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = permissions.mode();
            permissions.set_mode(if readonly {
                mode & !0o222
            } else {
                mode | 0o200
            });
        }
        #[cfg(not(unix))]
        permissions.set_readonly(readonly);
    }
    fs::set_permissions(path, permissions)?;
    Ok(())
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn command(program: &str, args: &[&str], path: &Path, input: Option<&str>) -> Result<String> {
    use std::{
        io::Write,
        process::{Command, Stdio},
    };
    let mut child = Command::new(program)
        .args(args)
        .arg(path)
        .env("LC_ALL", "C")
        .env_remove("POSIXLY_CORRECT")
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("无法启动 {program}，请确认系统已安装访问控制列表工具"))?;
    if let Some(input) = input {
        let result = child
            .stdin
            .take()
            .context("无法写入访问控制列表")?
            .write_all(input.as_bytes());
        if let Err(error) = result {
            let _ = child.kill();
            let _ = child.wait();
            return Err(error.into());
        }
    }
    let output = child.wait_with_output()?;
    ensure!(
        output.status.success(),
        "访问控制列表操作失败：{}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(String::from_utf8_lossy(&output.stdout)
        .trim_end()
        .to_owned())
}

#[cfg(target_os = "linux")]
fn read_acl(path: &Path) -> Result<(&'static str, String)> {
    Ok((
        "POSIX ACL",
        command("/usr/bin/getfacl", &["-c", "-n", "-E", "--"], path, None)?,
    ))
}

#[cfg(target_os = "linux")]
fn write_acl(path: &Path, acl: &str) -> Result<()> {
    command("/usr/bin/setfacl", &["--set-file=-", "--"], path, Some(acl)).map(|_| ())
}

#[cfg(target_os = "macos")]
fn read_acl(path: &Path) -> Result<(&'static str, String)> {
    let text = command("/bin/ls", &["-lde", "-b"], path, None)?;
    let entries = text
        .lines()
        .skip(1)
        .filter_map(|line| {
            let (index, value) = line.trim_start().split_once(':')?;
            index.parse::<usize>().ok()?;
            Some(value.trim_start())
        })
        .collect::<Vec<_>>()
        .join("\n");
    Ok(("macOS ACL", entries))
}

#[cfg(target_os = "macos")]
fn write_acl(path: &Path, acl: &str) -> Result<()> {
    if acl.trim().is_empty() {
        command("/bin/chmod", &["-N"], path, None).map(|_| ())
    } else {
        command("/bin/chmod", &["-E"], path, Some(acl)).map(|_| ())
    }
}

#[cfg(windows)]
mod windows {
    use super::*;
    use std::{ffi::c_void, os::windows::ffi::OsStrExt, ptr};
    use windows_sys::Win32::{
        Foundation::LocalFree,
        Security::{
            ACL,
            Authorization::{
                ConvertSecurityDescriptorToStringSecurityDescriptorW,
                ConvertStringSecurityDescriptorToSecurityDescriptorW, GetNamedSecurityInfoW,
                SE_FILE_OBJECT, SetNamedSecurityInfoW,
            },
            DACL_SECURITY_INFORMATION, GetSecurityDescriptorControl, GetSecurityDescriptorDacl,
            PROTECTED_DACL_SECURITY_INFORMATION, SE_DACL_PROTECTED,
            UNPROTECTED_DACL_SECURITY_INFORMATION,
        },
    };

    struct Local(*mut c_void);
    impl Drop for Local {
        fn drop(&mut self) {
            // The pointer was allocated by a Windows security descriptor API.
            unsafe { LocalFree(self.0) };
        }
    }
    fn check(code: u32) -> Result<()> {
        if code != 0 {
            return Err(std::io::Error::from_raw_os_error(code as i32).into());
        }
        Ok(())
    }
    fn wide(path: &Path) -> Vec<u16> {
        path.as_os_str().encode_wide().chain([0]).collect()
    }
    pub(super) fn read(path: &Path) -> Result<(&'static str, String)> {
        let path = wide(path);
        let mut descriptor = ptr::null_mut();
        // All optional output pointers are null; Windows allocates descriptor.
        check(unsafe {
            GetNamedSecurityInfoW(
                path.as_ptr(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                &mut descriptor,
            )
        })?;
        let descriptor = Local(descriptor);
        let mut value = ptr::null_mut();
        let mut length = 0;
        // Windows supplies a NUL-terminated UTF-16 buffer and its length.
        ensure!(
            unsafe {
                ConvertSecurityDescriptorToStringSecurityDescriptorW(
                    descriptor.0,
                    1,
                    DACL_SECURITY_INFORMATION,
                    &mut value,
                    &mut length,
                )
            } != 0,
            "{}",
            std::io::Error::last_os_error()
        );
        let allocation = Local(value.cast());
        let text = unsafe { std::slice::from_raw_parts(value, length as usize) };
        let text = String::from_utf16_lossy(text)
            .trim_end_matches('\0')
            .to_owned();
        drop(allocation);
        Ok(("Windows SDDL (DACL)", text))
    }

    pub(super) fn write(path: &Path, acl: &str) -> Result<()> {
        ensure!(acl.starts_with("D:"), "请输入 D: 开头的 Windows DACL SDDL");
        if read(path)?.1 == acl {
            return Ok(());
        }
        let path = wide(path);
        let acl: Vec<u16> = acl.encode_utf16().chain([0]).collect();
        let mut descriptor = ptr::null_mut();
        // SDDL is validated by the OS; Windows allocates the descriptor.
        ensure!(
            unsafe {
                ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    acl.as_ptr(),
                    1,
                    &mut descriptor,
                    ptr::null_mut(),
                )
            } != 0,
            "{}",
            std::io::Error::last_os_error()
        );
        let descriptor = Local(descriptor);
        let mut present = 0;
        let mut defaulted = 0;
        let mut dacl: *mut ACL = ptr::null_mut();
        // DACL remains valid as long as descriptor is retained.
        ensure!(
            unsafe {
                GetSecurityDescriptorDacl(descriptor.0, &mut present, &mut dacl, &mut defaulted)
            } != 0,
            "{}",
            std::io::Error::last_os_error()
        );
        ensure!(present != 0 && !dacl.is_null(), "不允许设置空指针 DACL");
        let mut control = 0;
        let mut revision = 0;
        ensure!(
            unsafe { GetSecurityDescriptorControl(descriptor.0, &mut control, &mut revision) } != 0,
            "{}",
            std::io::Error::last_os_error()
        );
        let inheritance = if control & SE_DACL_PROTECTED != 0 {
            PROTECTED_DACL_SECURITY_INFORMATION
        } else {
            UNPROTECTED_DACL_SECURITY_INFORMATION
        };
        check(unsafe {
            SetNamedSecurityInfoW(
                path.as_ptr(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION | inheritance,
                ptr::null_mut(),
                ptr::null_mut(),
                dacl,
                ptr::null_mut(),
            )
        })
    }
}

#[cfg(windows)]
fn read_acl(path: &Path) -> Result<(&'static str, String)> {
    windows::read(path)
}

#[cfg(windows)]
fn write_acl(path: &Path, acl: &str) -> Result<()> {
    windows::write(path, acl)
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn read_acl(_path: &Path) -> Result<(&'static str, String)> {
    anyhow::bail!("当前系统不支持访问控制列表")
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn write_acl(_path: &Path, _acl: &str) -> Result<()> {
    anyhow::bail!("当前系统不支持访问控制列表")
}
