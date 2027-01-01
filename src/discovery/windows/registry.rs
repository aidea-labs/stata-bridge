use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::{ERROR_MORE_DATA, ERROR_NO_MORE_ITEMS, ERROR_SUCCESS};
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_32KEY, KEY_WOW64_64KEY,
    RRF_RT_REG_EXPAND_SZ, RRF_RT_REG_SZ, RegCloseKey, RegEnumKeyExW, RegGetValueW, RegOpenKeyExW,
};
use windows_sys::core::{PCWSTR, w};

use super::STATA_EDITIONS;

struct RegistryKey(HKEY);

impl Drop for RegistryKey {
    fn drop(&mut self) {
        unsafe { RegCloseKey(self.0) };
    }
}

/// Read uninstall metadata through the UTF-16 API rather than decoding the
/// output of a localized command. Both registry views can contain installers.
pub(super) fn install_locations() -> Vec<PathBuf> {
    let mut installations = Vec::new();
    let uninstall = w!(r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall");
    for root in [HKEY_LOCAL_MACHINE, HKEY_CURRENT_USER] {
        for view in [KEY_WOW64_64KEY, KEY_WOW64_32KEY] {
            let mut handle = null_mut();
            if unsafe { RegOpenKeyExW(root, uninstall, 0, KEY_READ | view, &mut handle) }
                != ERROR_SUCCESS
            {
                continue;
            }
            let key = RegistryKey(handle);
            // Windows registry key names have at most 255 UTF-16 code units.
            let mut name = [0u16; 256];
            for index in 0.. {
                let mut count = name.len() as u32;
                let status = unsafe {
                    RegEnumKeyExW(
                        key.0,
                        index,
                        name.as_mut_ptr(),
                        &mut count,
                        null_mut(),
                        null_mut(),
                        null_mut(),
                        null_mut(),
                    )
                };
                match status {
                    ERROR_SUCCESS => {
                        let Some(terminator) = name.get_mut(count as usize) else {
                            continue;
                        };
                        *terminator = 0;
                    }
                    ERROR_MORE_DATA => continue,
                    ERROR_NO_MORE_ITEMS => break,
                    _ => break,
                }
                if let Some(path) = install_location(&key, name.as_ptr())
                    && STATA_EDITIONS
                        .iter()
                        .any(|(exe, _, _)| path.join(exe).is_file())
                {
                    installations.push(path);
                }
            }
        }
    }
    installations
}

fn install_location(key: &RegistryKey, subkey: PCWSTR) -> Option<PathBuf> {
    let flags = RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ;
    let value = w!("InstallLocation");
    let mut bytes = 0;
    // RegGetValue expands REG_EXPAND_SZ by default, including the sizing call.
    if unsafe {
        RegGetValueW(
            key.0,
            subkey,
            value,
            flags,
            null_mut(),
            null_mut(),
            &mut bytes,
        )
    } != ERROR_SUCCESS
        || !(2..=64 * 1024).contains(&bytes)
    {
        return None;
    }
    let mut path = vec![0u16; (bytes as usize).div_ceil(2)];
    if unsafe {
        RegGetValueW(
            key.0,
            subkey,
            value,
            flags,
            null_mut(),
            path.as_mut_ptr().cast(),
            &mut bytes,
        )
    } != ERROR_SUCCESS
    {
        return None;
    }
    let end = path.iter().position(|&word| word == 0)?;
    let path = &path[..end];
    let quote = b'"' as u16;
    let path = path
        .strip_prefix(&[quote])
        .and_then(|path| path.strip_suffix(&[quote]))
        .unwrap_or(path);
    let result = PathBuf::from(OsString::from_wide(path));
    result.is_absolute().then_some(result)
}
