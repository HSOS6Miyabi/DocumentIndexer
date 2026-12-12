//! OS-backed v1 shared-memory response slots for the managed CloudSync server.
//! The child owns a slot reservation until it consumes the response. The
//! publication word transfers exclusive access with acquire/release ordering.
use anyhow::Result;
use std::{
    ptr::{self, NonNull},
    sync::atomic::{AtomicU64, Ordering},
};

pub(crate) const ENV: &str = "CLOUDSYNC_DOCUMENT_INDEXER_SHM_V1";
pub(crate) const SLOTS: usize = 4;
const STRIDE: usize = 8 * 1024 * 1024;
const HEADER: usize = 64;
const CAPACITY: usize = STRIDE - HEADER;
pub(crate) const THRESHOLD: usize = 64 * 1024;
const LENGTH: usize = SLOTS * STRIDE;

#[cfg(unix)]
struct Name(std::ffi::CString);

#[cfg(unix)]
impl Drop for Name {
    fn drop(&mut self) {
        // The child normally unlinks the name immediately after mapping it.
        // This also cleans up a name when child startup fails.
        unsafe { libc::shm_unlink(self.0.as_ptr()) };
    }
}

pub(crate) struct Writer {
    address: NonNull<u8>,
    name: String,
    #[cfg(unix)]
    _owner: Name,
    #[cfg(windows)]
    handle: windows_sys::Win32::Foundation::HANDLE,
}

// The pipe writer owns this mapping; only that task writes payloads.
unsafe impl Send for Writer {}

impl Writer {
    pub(crate) fn name(&self) -> &str {
        &self.name
    }

    #[cfg(unix)]
    pub(crate) fn create() -> Result<Self> {
        use anyhow::Context;
        use std::{
            ffi::CString,
            fs::File,
            os::fd::{AsRawFd, FromRawFd},
        };
        let random = uuid::Uuid::new_v4().simple().to_string();
        // Darwin limits POSIX shared-memory names to 31 characters.
        let name = format!("/di-{}", &random[..24]);
        let c_name = CString::new(name.as_str())?;
        let fd = unsafe {
            libc::shm_open(
                c_name.as_ptr(),
                libc::O_RDWR | libc::O_CREAT | libc::O_EXCL,
                0o600,
            )
        };
        if fd < 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        let owner = Name(c_name);
        let file = unsafe { File::from_raw_fd(fd) };
        if unsafe { libc::ftruncate(file.as_raw_fd(), LENGTH as libc::off_t) } != 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        // Reserve the tmpfs pages on Linux. If /dev/shm is constrained, fall
        // back to pipes rather than risking SIGBUS on a subsequent write.
        #[cfg(target_os = "linux")]
        {
            let error =
                unsafe { libc::posix_fallocate(file.as_raw_fd(), 0, LENGTH as libc::off_t) };
            if error != 0 {
                return Err(std::io::Error::from_raw_os_error(error).into());
            }
        }
        let address = unsafe {
            libc::mmap(
                ptr::null_mut(),
                LENGTH,
                libc::PROT_READ | libc::PROT_WRITE,
                libc::MAP_SHARED,
                file.as_raw_fd(),
                0,
            )
        };
        if address == libc::MAP_FAILED {
            return Err(std::io::Error::last_os_error().into());
        }
        Ok(Self {
            address: NonNull::new(address.cast()).context("共享内存地址无效")?,
            name,
            _owner: owner,
        })
    }

    #[cfg(windows)]
    pub(crate) fn create() -> Result<Self> {
        use windows_sys::Win32::{
            Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, INVALID_HANDLE_VALUE},
            System::Memory::{
                CreateFileMappingW, FILE_MAP_READ, FILE_MAP_WRITE, MapViewOfFile, PAGE_READWRITE,
            },
        };
        let name = format!("Local\\di-{}", uuid::Uuid::new_v4().simple());
        let wide: Vec<u16> = name.encode_utf16().chain([0]).collect();
        // Pagefile-backed memory, with the default security descriptor of the
        // parent's access token. The child inherits the random mapping name.
        let handle = unsafe {
            CreateFileMappingW(
                INVALID_HANDLE_VALUE,
                ptr::null(),
                PAGE_READWRITE,
                0,
                LENGTH as u32,
                wide.as_ptr(),
            )
        };
        if handle.is_null() {
            return Err(std::io::Error::last_os_error().into());
        }
        if unsafe { GetLastError() } == ERROR_ALREADY_EXISTS {
            unsafe { CloseHandle(handle) };
            anyhow::bail!("共享内存名称已存在");
        }
        let view = unsafe { MapViewOfFile(handle, FILE_MAP_READ | FILE_MAP_WRITE, 0, 0, LENGTH) };
        let address = NonNull::new(view.Value.cast());
        let error = std::io::Error::last_os_error();
        let Some(address) = address else {
            unsafe { CloseHandle(handle) };
            return Err(error.into());
        };
        // Retain the handle so the child can open the named section.
        Ok(Self {
            address,
            name,
            handle,
        })
    }

    #[cfg(not(any(unix, windows)))]
    pub(crate) fn create() -> Result<Self> {
        anyhow::bail!("当前平台不支持共享内存")
    }

    pub(crate) fn publish(&mut self, slot: usize, id: u64, bytes: &[u8]) -> bool {
        if slot >= SLOTS
            || id == 0
            || id == u64::MAX
            || !(THRESHOLD..=CAPACITY).contains(&bytes.len())
        {
            return false;
        }
        // SAFETY: the mapping is page aligned; every slot begins at an aligned
        // offset. The atomic word guards the payload, and all payload access
        // uses raw pointers instead of overlapping Rust references.
        let start = unsafe { self.address.as_ptr().add(slot * STRIDE) };
        let publication = unsafe { AtomicU64::from_ptr(start.cast::<u64>()) };
        if publication
            .compare_exchange(0, u64::MAX, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            return false;
        }
        unsafe { ptr::copy_nonoverlapping(bytes.as_ptr(), start.add(HEADER), bytes.len()) };
        publication.store(id, Ordering::Release);
        true
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        #[cfg(unix)]
        unsafe {
            libc::munmap(self.address.as_ptr().cast(), LENGTH);
        }
        #[cfg(windows)]
        unsafe {
            use windows_sys::Win32::System::Memory::{MEMORY_MAPPED_VIEW_ADDRESS, UnmapViewOfFile};
            UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS {
                Value: self.address.as_ptr().cast(),
            });
            windows_sys::Win32::Foundation::CloseHandle(self.handle);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn publication_is_bounded_and_requires_release() -> Result<()> {
        let mut mapping = Writer::create()?;
        let data = vec![0x53; THRESHOLD];
        assert!(!mapping.publish(SLOTS, 1, &data));
        assert!(!mapping.publish(0, 0, &data));
        assert!(!mapping.publish(0, 1, &data[..THRESHOLD - 1]));
        assert!(mapping.publish(0, 17, &data));
        assert!(!mapping.publish(0, 18, &data));
        let start = mapping.address.as_ptr();
        let publication = unsafe { AtomicU64::from_ptr(start.cast::<u64>()) };
        assert_eq!(publication.load(Ordering::Acquire), 17);
        let copied = unsafe { std::slice::from_raw_parts(start.add(HEADER), data.len()) };
        assert_eq!(copied, data);
        publication.store(0, Ordering::Release);
        assert!(mapping.publish(0, 18, &data));
        assert!(mapping.publish(1, 19, &data));
        Ok(())
    }
}
