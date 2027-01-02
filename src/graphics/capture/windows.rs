use std::fs::{self, File};
use std::io::{self, Read};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};
use windows_sys::Win32::Storage::FileSystem::{
    CreateDirectoryW, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_REPARSE_POINT,
};

use crate::discovery::{StataEdition, StataInstallation};
use crate::runtime::windows_stata_path;
use crate::windows_security::{PrivateSecurity, verify_private, wide};

use super::GraphFailure;

pub(in crate::graphics) fn verified_installation(installation: &StataInstallation) -> bool {
    // Windows x64 StataNow/MP 19.5 (521.19.5.048). Only graph capture has
    // been verified on this image; this check does not authorize streaming.
    const FILE_BYTES: u64 = 87_251_152;
    const SHA256: [u8; 32] = [
        0xfd, 0xc4, 0x7c, 0x25, 0xec, 0x73, 0xee, 0x16, 0x16, 0xd4, 0xad, 0x5f, 0x26, 0x73, 0x49,
        0x36, 0x7e, 0x35, 0x36, 0xa3, 0xe0, 0x90, 0x31, 0xa8, 0xa6, 0xd0, 0x02, 0x06, 0xa7, 0x08,
        0x41, 0xb5,
    ];
    if !cfg!(target_arch = "x86_64")
        || installation.edition != StataEdition::MP
        || installation.version != "19.5"
    {
        return false;
    }
    let Some(file) = installation
        .library
        .as_ref()
        .and_then(|path| File::open(path).ok())
    else {
        return false;
    };
    if !file
        .metadata()
        .is_ok_and(|metadata| metadata.is_file() && metadata.len() == FILE_BYTES)
    {
        return false;
    }
    let mut file = file.take(FILE_BYTES + 1);
    let mut buffer = [0; 64 * 1024];
    let mut digest = Sha256::new();
    loop {
        match file.read(&mut buffer) {
            Ok(0) => break,
            Ok(count) => digest.update(&buffer[..count]),
            Err(_) => return false,
        }
    }
    file.limit() == 1 && <[u8; 32]>::from(digest.finalize()) == SHA256
}

struct CaptureDirectory(PathBuf);

impl CaptureDirectory {
    fn create(parent: &Path) -> io::Result<Self> {
        let parent = fs::canonicalize(parent)?;
        let directory = File::options()
            .read(true)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(&parent)?;
        verify_private(directory.as_raw_handle())?;

        // Install the private, inheritable ACL atomically. Stata creates
        // the output file, so it must inherit protection from this directory.
        let security = PrivateSecurity::new(true)?;
        for _ in 0..8 {
            let mut random = [0; 16];
            getrandom::fill(&mut random).map_err(io::Error::other)?;
            let path = parent.join(format!(
                "stata-bridge-graph-{:032x}",
                u128::from_be_bytes(random)
            ));
            let name = wide(path.as_os_str())?;
            if unsafe { CreateDirectoryW(name.as_ptr(), &security.attributes()) } != 0 {
                return Ok(Self(path));
            }
            let error = io::Error::last_os_error();
            if error.kind() != io::ErrorKind::AlreadyExists {
                return Err(error);
            }
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "could not create a unique Stata graph directory",
        ))
    }

    fn close(mut self) -> io::Result<()> {
        fs::remove_dir_all(&self.0)?;
        self.0.clear();
        Ok(())
    }
}

impl Drop for CaptureDirectory {
    fn drop(&mut self) {
        if !self.0.as_os_str().is_empty() {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
}

pub(in crate::graphics) fn capture(
    limit: usize,
    extension: &'static str,
    produce: impl FnOnce(&str) -> Result<String, GraphFailure>,
) -> Result<Vec<u8>, GraphFailure> {
    capture_in(&std::env::temp_dir(), limit, extension, produce)
}

fn capture_in(
    parent: &Path,
    limit: usize,
    extension: &'static str,
    produce: impl FnOnce(&str) -> Result<String, GraphFailure>,
) -> Result<Vec<u8>, GraphFailure> {
    let file_error = |error: io::Error| GraphFailure::new("graph_file_error", error.to_string());
    let directory = CaptureDirectory::create(parent).map_err(file_error)?;
    let result = (|| {
        // Never use Stata graph names or other user input as a filename.
        let file = directory.0.join("capture").with_extension(extension);
        let argument = windows_stata_path(&file)
            .filter(|text| !text.contains(['"', '`', '$']) && !text.chars().any(char::is_control))
            .ok_or_else(|| {
                GraphFailure::new(
                    "invalid_graph_path",
                    "The private temporary path cannot be passed literally to Stata",
                )
            })?
            .replace('\\', "/");
        produce(&argument)?;
        read_capture(&file, limit).map_err(|error| {
            if error.kind() == io::ErrorKind::FileTooLarge {
                GraphFailure::new(
                    "graph_too_large",
                    format!("Graph output exceeds {limit} bytes"),
                )
            } else {
                file_error(error)
            }
        })
    })();
    directory.close().map_err(file_error)?;
    result
}

fn read_capture(path: &Path, limit: usize) -> io::Result<Vec<u8>> {
    let file = File::options()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "expected a regular Stata graph file",
        ));
    }
    verify_private(file.as_raw_handle())?;
    if metadata.len() > limit as u64 {
        return Err(io::ErrorKind::FileTooLarge.into());
    }
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    file.take((limit as u64).saturating_add(1))
        .read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(io::ErrorKind::FileTooLarge.into());
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_private_output_in_a_unique_unicode_directory_and_cleans_up() {
        let fixture = CaptureDirectory::create(&std::env::temp_dir()).unwrap();
        let parent = fixture.0.join("临时 图形");
        fs::create_dir(&parent).unwrap();
        let mut used = Vec::new();
        for _ in 0..2 {
            let bytes = capture_in(&parent, 4, "svg", |path| {
                let path = Path::new(path);
                assert_eq!(path.file_name().unwrap(), "capture.svg");
                assert!(!path.exists());
                let output_directory = path.parent().unwrap();
                fs::write(path, [1, 2, 3, 4]).unwrap();
                used.push(output_directory.to_path_buf());
                Ok(String::new())
            })
            .unwrap_or_else(|error| panic!("{}", error.message));
            assert_eq!(bytes, [1, 2, 3, 4]);
            assert!(fs::read_dir(&parent).unwrap().next().is_none());
        }
        assert_ne!(used[0], used[1]);
    }

    #[test]
    fn cleans_up_after_oversized_output_and_producer_errors() {
        let parent = CaptureDirectory::create(&std::env::temp_dir()).unwrap();
        let oversized = capture_in(&parent.0, 4, "gph", |path| {
            fs::write(path, [1, 2, 3, 4, 5]).unwrap();
            Ok(String::new())
        })
        .unwrap_err();
        assert_eq!(oversized.code, "graph_too_large");
        assert!(fs::read_dir(&parent.0).unwrap().next().is_none());
        let failed = capture_in(&parent.0, 4, "gph", |path| {
            fs::write(path, [1, 2, 3]).unwrap();
            Err(GraphFailure::new("fixture_failed", "Stata failed"))
        })
        .unwrap_err();
        assert_eq!(failed.code, "fixture_failed");
        assert!(fs::read_dir(&parent.0).unwrap().next().is_none());
    }

    #[test]
    fn rejects_a_temporary_path_with_stata_macro_syntax() {
        let fixture = CaptureDirectory::create(&std::env::temp_dir()).unwrap();
        let parent = fixture.0.join("$literal");
        fs::create_dir(&parent).unwrap();
        let failed = capture_in(&parent, 4, "bin", |_| {
            panic!("must reject the path before entering Stata")
        })
        .unwrap_err();
        assert_eq!(failed.code, "invalid_graph_path");
        assert!(fs::read_dir(&parent).unwrap().next().is_none());
    }
}
