use std::fs::{self, File};
use std::io;
use std::os::windows::fs::MetadataExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle};
use std::path::{Path, PathBuf};
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::{
    ERROR_ALREADY_EXISTS, GENERIC_READ, GENERIC_WRITE, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Storage::FileSystem::{
    CREATE_NEW, CreateDirectoryW, CreateFileW, FILE_ATTRIBUTE_DIRECTORY,
    FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_FLAGS_AND_ATTRIBUTES, FILE_GENERIC_WRITE, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE,
    FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_WRITE_DATA, GetBinaryTypeW, OPEN_ALWAYS, OPEN_EXISTING,
    READ_CONTROL,
};

use crate::windows_security::{PrivateSecurity, verify_private, wide};

const SHARE: u32 = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;

pub(crate) fn create_private_dirs(path: &Path) -> io::Result<()> {
    if path.as_os_str().is_empty() || path.is_dir() {
        return Ok(());
    }
    let parent = path.parent().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            "directory has no accessible parent",
        )
    })?;
    create_private_dirs(parent)?;
    let path = in_canonical_parent(path)?;
    let name = wide(path.as_os_str())?;
    let security = PrivateSecurity::new(true)?;
    if unsafe { CreateDirectoryW(name.as_ptr(), &security.attributes()) } != 0 {
        return Ok(());
    }
    let error = io::Error::last_os_error();
    if error.raw_os_error() == Some(ERROR_ALREADY_EXISTS as i32) && path.is_dir() {
        return Ok(());
    }
    Err(error)
}

fn in_canonical_parent(path: &Path) -> io::Result<PathBuf> {
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "expected a file name"))?;
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    Ok(fs::canonicalize(parent)?.join(name))
}

fn open(
    path: &Path,
    access: u32,
    disposition: u32,
    flags: FILE_FLAGS_AND_ATTRIBUTES,
    security: Option<&PrivateSecurity>,
) -> io::Result<File> {
    let name = wide(path.as_os_str())?;
    let attributes = security.map(PrivateSecurity::attributes);
    let attr = attributes.as_ref().map_or(std::ptr::null(), |value| value);
    let handle = unsafe {
        CreateFileW(
            name.as_ptr(),
            access,
            SHARE,
            attr,
            disposition,
            flags | FILE_FLAG_OPEN_REPARSE_POINT,
            null_mut(),
        )
    };
    if handle == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { File::from_raw_handle(handle) })
}

fn regular_file(file: &File) -> io::Result<()> {
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "expected a regular file, not a reparse point",
        ));
    }
    Ok(())
}

pub(crate) fn new_database_file(path: &Path) -> io::Result<File> {
    let security = PrivateSecurity::new(false)?;
    open(
        &in_canonical_parent(path)?,
        GENERIC_WRITE,
        CREATE_NEW,
        0,
        Some(&security),
    )
}

pub(crate) fn open_log(path: &Path, create_new: bool) -> io::Result<File> {
    let security = PrivateSecurity::new(false)?;
    let file = open(
        &in_canonical_parent(path)?,
        GENERIC_READ | (FILE_GENERIC_WRITE & !FILE_WRITE_DATA),
        if create_new { CREATE_NEW } else { OPEN_ALWAYS },
        0,
        Some(&security),
    )?;
    regular_file(&file)?;
    verify_private(file.as_raw_handle())?;
    Ok(file)
}

pub(crate) fn temporary_export(parent: &Path) -> io::Result<tempfile::NamedTempFile> {
    let security = PrivateSecurity::new(false)?;
    tempfile::Builder::new().make_in(parent, |path| {
        open(
            &in_canonical_parent(path)?,
            GENERIC_READ | GENERIC_WRITE,
            CREATE_NEW,
            0,
            Some(&security),
        )
    })
}

pub(crate) fn validate_database_files(path: &Path) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("expected a database directory"))?;
    // SQLite creates WAL/SHM files itself using the directory's inherited
    // access list. A private main file alone would leave those files exposed.
    let dir = open(
        parent,
        READ_CONTROL | FILE_READ_ATTRIBUTES,
        OPEN_EXISTING,
        FILE_FLAG_BACKUP_SEMANTICS,
        None,
    )?;
    let attr = dir.metadata()?.file_attributes();
    if attr & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT) != FILE_ATTRIBUTE_DIRECTORY
    {
        return Err(io::Error::other("expected a real database directory"));
    }
    verify_private(dir.as_raw_handle())?;

    for suffix in ["", "-wal", "-shm", "-journal"] {
        let mut sidecar = path.as_os_str().to_os_string();
        sidecar.push(suffix);
        match verify_database_file(Path::new(&sidecar)) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            result => result?,
        }
    }
    Ok(())
}

fn verify_database_file(path: &Path) -> io::Result<()> {
    let file = open(
        path,
        READ_CONTROL | FILE_READ_ATTRIBUTES,
        OPEN_EXISTING,
        0,
        None,
    )?;
    regular_file(&file)?;
    verify_private(file.as_raw_handle())
}

pub(crate) fn executable_file(path: &Path) -> bool {
    const SCS_32BIT_BINARY: u32 = 0;
    const SCS_64BIT_BINARY: u32 = 6;

    if !path
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("exe"))
        || !path.is_file()
    {
        return false;
    }
    let Ok(path) = fs::canonicalize(path).and_then(|path| wide(path.as_os_str())) else {
        return false;
    };
    // Ask Windows to classify the image without launching it.
    let mut kind = 0;
    let recognized = unsafe { GetBinaryTypeW(path.as_ptr(), &mut kind) };
    recognized != 0 && matches!(kind, SCS_32BIT_BINARY | SCS_64BIT_BINARY)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Seek};

    #[test]
    fn executable_check_accepts_an_exe_and_rejects_non_executables() {
        assert!(executable_file(&std::env::current_exe().unwrap()));
        let root = tempfile::tempdir().unwrap();
        let invalid = root.path().join("not-a-program.exe");
        fs::write(&invalid, b"MZ but not a PE image").unwrap();
        assert!(!executable_file(&invalid));
        assert!(!executable_file(root.path()));
    }

    #[test]
    fn executable_check_rejects_a_truncated_image() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("incomplete.EXE");
        let mut source = File::open(std::env::current_exe().unwrap()).unwrap();
        let mut dos_header = [0; 64];
        source.read_exact(&mut dos_header).unwrap();
        let pe_offset = u32::from_le_bytes(dos_header[60..64].try_into().unwrap());
        source.rewind().unwrap();

        let mut incomplete = File::create(&path).unwrap();
        // Keep the signature and COFF header, omitting the rest of the image.
        io::copy(&mut source.take(u64::from(pe_offset) + 24), &mut incomplete).unwrap();
        drop(incomplete);

        assert!(!executable_file(&path));
    }

    #[test]
    fn new_private_artifacts_reopen_and_do_not_replace_existing_files() {
        let root = tempfile::tempdir().unwrap();
        let private = root.path().join("données 项目").join(".stata");
        create_private_dirs(&private).unwrap();
        let database = private.join("history file.db");
        drop(new_database_file(&database).unwrap());
        assert_eq!(
            new_database_file(&database).unwrap_err().kind(),
            io::ErrorKind::AlreadyExists
        );
        validate_database_files(&database).unwrap();
        let log = private.join("execution.log");
        drop(open_log(&log, true).unwrap());
        drop(open_log(&log, false).unwrap());
        let export = temporary_export(&private).unwrap();
        verify_private(export.as_file().as_raw_handle()).unwrap();
    }
}
