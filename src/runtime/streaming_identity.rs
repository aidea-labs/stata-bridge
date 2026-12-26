//! Identify the Mach-O image behind the native functions used for streaming.

use std::ffi::c_void;
use std::fs::{File, Metadata, OpenOptions};
use std::io::{self, Read};
use std::mem::{MaybeUninit, size_of};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;

use sha2::{Digest, Sha256};

use crate::loader::StataLoader;

// Universal StataNow MP 19.5.015 dylib, tested on macOS ARM64. This identifies
// the exact file used in the threaded capture experiments, including its slices.
const VERIFIED_FILE_SIZE: u64 = 136_102_224;
const VERIFIED_SHA256: [u8; 32] = [
    0x08, 0x37, 0x41, 0x4b, 0xa2, 0x82, 0x84, 0xa3, 0xed, 0x6b, 0xe0, 0xea, 0xb8, 0x40, 0x5a, 0xa8,
    0xdc, 0xb5, 0x0e, 0x76, 0x96, 0x91, 0x1d, 0x8d, 0x3e, 0x9b, 0xff, 0x3d, 0xea, 0x2f, 0xd9, 0x44,
];

const SYMBOLS: &[&[u8]] = &[
    b"StataSO_Main\0",
    b"StataSO_Execute\0",
    b"StataSO_GetOutputBuffer\0",
    b"StataSO_ClearOutputBuffer\0",
    b"StataSO_SetOutputBufferSz\0",
    b"StataSO_SetBreak\0",
    b"StataSO_Shutdown\0",
];

pub(super) struct Candidate {
    file: File,
    before_load: FileIdentity,
}

impl Candidate {
    pub(super) fn open(path: &Path) -> Option<Self> {
        // Keep the file open through loading and verification. An atomic
        // replacement of the path does not retarget this descriptor.
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NONBLOCK)
            .open(path)
            .ok()?;
        let metadata = file.metadata().ok()?;
        (metadata.is_file() && metadata.len() == VERIFIED_FILE_SIZE).then(|| Self {
            file,
            before_load: FileIdentity::from_metadata(&metadata),
        })
    }

    pub(super) fn matches(mut self, loader: &StataLoader) -> bool {
        // Check actual VM mappings, not the path reported by dladdr. dyld
        // can resolve a different file or a symbol from a dependency.
        if !SYMBOLS.iter().all(|symbol| {
            let address = unsafe { loader.get_symbol::<*const c_void>(symbol) };
            address.is_ok_and(|symbol| mapped_file(*symbol) == Some(self.before_load))
        }) {
            return false;
        }

        file_digest((&mut self.file).take(VERIFIED_FILE_SIZE + 1))
            .is_ok_and(|(size, digest)| size == VERIFIED_FILE_SIZE && digest == VERIFIED_SHA256)
            && self
                .file
                .metadata()
                .is_ok_and(|metadata| FileIdentity::from_metadata(&metadata) == self.before_load)
    }
}

fn file_digest(mut file: impl Read) -> io::Result<(u64, [u8; 32])> {
    let mut digest = Sha256::new();
    let mut buffer = [0; 64 * 1024];
    let mut size = 0;
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            return Ok((size, digest.finalize().into()));
        }
        digest.update(&buffer[..read]);
        size += read as u64;
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct FileIdentity {
    device: u64,
    inode: u64,
    length: u64,
    modified: (i64, i64),
    changed: (i64, i64),
}

impl FileIdentity {
    fn from_metadata(metadata: &Metadata) -> Self {
        Self {
            device: metadata.dev(),
            inode: metadata.ino(),
            length: metadata.len(),
            modified: (metadata.mtime(), metadata.mtime_nsec()),
            changed: (metadata.ctime(), metadata.ctime_nsec()),
        }
    }
}

fn mapped_file(address: *const c_void) -> Option<FileIdentity> {
    let address = address as u64;
    let mut info = MaybeUninit::<libc::proc_regionwithpathinfo>::uninit();
    let size = size_of::<libc::proc_regionwithpathinfo>() as libc::c_int;
    // SAFETY: proc_pidinfo writes at most size bytes to the supplied buffer.
    let read = unsafe {
        libc::proc_pidinfo(
            libc::getpid(),
            libc::PROC_PIDREGIONPATHINFO,
            address,
            info.as_mut_ptr().cast(),
            size,
        )
    };
    if read != size {
        return None;
    }
    // SAFETY: the kernel reported that it populated the entire structure.
    let info = unsafe { info.assume_init() };
    let region = info.prp_prinfo;
    if address.checked_sub(region.pri_address)? >= region.pri_size {
        return None;
    }
    let file = info.prp_vip.vip_vi.vi_stat;
    Some(FileIdentity {
        device: file.vst_dev.into(),
        inode: file.vst_ino,
        length: file.vst_size.try_into().ok()?,
        modified: (file.vst_mtime, file.vst_mtimensec),
        changed: (file.vst_ctime, file.vst_ctimensec),
    })
}
