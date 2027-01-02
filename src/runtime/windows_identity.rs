//! Verify the file and loaded module separately before enabling native polling.

use std::ffi::{OsString, c_void};
use std::fs::File;
use std::io::{self, Read};
use std::mem::MaybeUninit;
use std::os::windows::ffi::OsStringExt;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::ptr;

use sha2::{Digest, Sha256};
use windows_sys::Win32::Foundation::HMODULE;
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, FILE_SHARE_READ, GetFileInformationByHandle,
};
use windows_sys::Win32::System::LibraryLoader::{
    GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
    GetModuleFileNameW, GetModuleHandleExW,
};

use crate::discovery::{StataEdition, StataInstallation};
use crate::loader::StataLoader;

// Windows x64 StataNow/MP 19.5 (521.19.5.048), verified on Windows 11.
const FILE_BYTES: u64 = 87_251_152;
const SHA256: [u8; 32] = [
    0xfd, 0xc4, 0x7c, 0x25, 0xec, 0x73, 0xee, 0x16, 0x16, 0xd4, 0xad, 0x5f, 0x26, 0x73, 0x49, 0x36,
    0x7e, 0x35, 0x36, 0xa3, 0xe0, 0x90, 0x31, 0xa8, 0xa6, 0xd0, 0x02, 0x06, 0xa7, 0x08, 0x41, 0xb5,
];
const SYMBOLS: &[&[u8]] = &[
    b"StataSO_Main\0",
    b"StataSO_Execute\0",
    b"StataSO_GetOutputBuffer\0",
    b"StataSO_ClearOutputBuffer\0",
    b"StataSO_SetBreak\0",
    b"StataSO_Shutdown\0",
];

pub(crate) struct Candidate(File);

impl Candidate {
    pub(crate) fn open(installation: &StataInstallation) -> Option<Self> {
        if !cfg!(target_arch = "x86_64")
            || installation.edition != StataEdition::MP
            || installation.version != "19.5"
        {
            return None;
        }
        // Keep writes and replacement blocked while the library is loaded and
        // its symbols are checked. A failure leaves ordinary execution available.
        let file = File::options()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(installation.library.as_ref()?)
            .ok()?;
        let metadata = file.metadata().ok()?;
        if !metadata.is_file() || metadata.len() != FILE_BYTES {
            return None;
        }
        (digest(&file).ok()? == SHA256).then_some(Self(file))
    }

    pub(super) fn matches(self, loader: &StataLoader) -> bool {
        let Some(module) = module_of_symbol(loader, SYMBOLS[0]) else {
            return false;
        };
        if !SYMBOLS[1..]
            .iter()
            .all(|symbol| module_of_symbol(loader, symbol) == Some(module))
        {
            return false;
        }
        let Some(expected) = file_identity(&self.0) else {
            return false;
        };
        module_path(module)
            .and_then(|path| File::open(path).ok())
            .and_then(|file| file_identity(&file))
            == Some(expected)
    }
}

fn digest(file: &File) -> io::Result<[u8; 32]> {
    let mut file = file.take(FILE_BYTES + 1);
    let mut buffer = [0; 64 * 1024];
    let mut digest = Sha256::new();
    loop {
        let count = file.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        digest.update(&buffer[..count]);
    }
    if file.limit() != 1 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "unexpected Stata runtime size",
        ));
    }
    Ok(digest.finalize().into())
}

fn module_of_symbol(loader: &StataLoader, symbol: &[u8]) -> Option<HMODULE> {
    let address = unsafe { loader.get_symbol::<*const c_void>(symbol).ok()? };
    let mut module = ptr::null_mut();
    // The loader keeps the module live while resolving addresses. The first
    // flag makes Win32 interpret the second argument as an address.
    let found = unsafe {
        GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            address.cast(),
            &mut module,
        )
    };
    (found != 0 && !module.is_null()).then_some(module)
}

fn module_path(module: HMODULE) -> Option<OsString> {
    let mut name = vec![0; 32_768];
    let count = unsafe { GetModuleFileNameW(module, name.as_mut_ptr(), name.len() as u32) };
    (count != 0 && (count as usize) < name.len())
        .then(|| OsString::from_wide(&name[..count as usize]))
}

fn file_identity(file: &File) -> Option<(u32, u32, u32)> {
    let mut info = MaybeUninit::<BY_HANDLE_FILE_INFORMATION>::uninit();
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), info.as_mut_ptr()) } == 0 {
        return None;
    }
    let info = unsafe { info.assume_init() };
    (info.nFileIndexHigh != 0 || info.nFileIndexLow != 0).then_some((
        info.dwVolumeSerialNumber,
        info.nFileIndexHigh,
        info.nFileIndexLow,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_unrecognized_dll_even_with_matching_edition_version_and_size() {
        let directory = tempfile::tempdir().unwrap();
        let library = directory.path().join("mp-64.dll");
        File::create(&library).unwrap().set_len(FILE_BYTES).unwrap();
        let executable = directory.path().join("StataMP-64.exe");
        let installation = StataInstallation {
            entry_path: executable.clone(),
            install_dir: directory.path().to_path_buf(),
            executable,
            version: "19.5".into(),
            edition: StataEdition::MP,
            library: Some(library),
            license: None,
        };
        assert!(Candidate::open(&installation).is_none());
    }
}
