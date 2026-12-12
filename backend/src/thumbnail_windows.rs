//! Reuse the Windows Shell thumbnail cache through documented COM interfaces.
use anyhow::{Result, ensure};
use std::{
    ffi::{OsStr, c_void},
    os::windows::ffi::OsStrExt,
    path::Path,
    ptr::{self, NonNull},
};
use windows_sys::{
    Win32::{
        Foundation::SIZE,
        Graphics::Gdi::{
            BI_RGB, BITMAPINFO, CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC, GetDIBits, HBITMAP,
        },
        System::Com::{
            CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
            CoUninitialize,
        },
        UI::Shell::SHCreateItemFromParsingName,
    },
    core::GUID,
};

// Interface identifiers and ABI signatures from shobjidl_core.h / thumbcache.h.
const SHELL_ITEM: GUID = GUID::from_u128(0x43826d1e_e718_42ee_bc55_a1e261c37bfe);
const CACHE_CLASS: GUID = GUID::from_u128(0x50ef4544_ac9f_4a8e_b21b_8a26180db13f);
const CACHE_INTERFACE: GUID = GUID::from_u128(0xf676c15d_596a_4ce2_8234_33996f445db1);
const WTS_INCACHEONLY: i32 = 1;

#[repr(C)]
struct Unknown {
    query: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> i32,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
}

#[repr(C)]
struct ThumbnailCache {
    unknown: Unknown,
    get_thumbnail: unsafe extern "system" fn(
        *mut c_void,
        *mut c_void,
        u32,
        i32,
        *mut *mut c_void,
        *mut i32,
        *mut c_void,
    ) -> i32,
}

#[repr(C)]
struct SharedBitmap {
    unknown: Unknown,
    get_bitmap: unsafe extern "system" fn(*mut c_void, *mut HBITMAP) -> i32,
    get_size: unsafe extern "system" fn(*mut c_void, *mut SIZE) -> i32,
    get_format: unsafe extern "system" fn(*mut c_void, *mut i32) -> i32,
}

struct Apartment;
impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}

struct Com(NonNull<c_void>);
impl Com {
    fn checked(status: i32, pointer: *mut c_void) -> Result<Self> {
        ensure!(status >= 0, "Windows 缩略图接口不可用：{status:#x}");
        Ok(Self(
            NonNull::new(pointer).ok_or_else(|| anyhow::anyhow!("COM 返回空指针"))?,
        ))
    }

    fn raw(&self) -> *mut c_void {
        self.0.as_ptr()
    }

    // SAFETY: pointers are obtained for the corresponding documented interface.
    // All COM references remain on their originating apartment thread.
    unsafe fn table<T>(&self) -> &T {
        unsafe { &**self.raw().cast::<*const T>() }
    }
}
impl Drop for Com {
    fn drop(&mut self) {
        unsafe { (self.table::<Unknown>().release)(self.raw()) };
    }
}

fn thumbnail(path: &Path, flags: i32) -> Result<Vec<u8>> {
    let result = unsafe { CoInitializeEx(ptr::null_mut(), COINIT_APARTMENTTHREADED as u32) };
    ensure!(result >= 0, "无法初始化 Windows COM");
    let _apartment = Apartment;
    let path = crate::types::display_path(
        path.to_str()
            .ok_or_else(|| anyhow::anyhow!("文件路径无效"))?,
    );
    let wide: Vec<u16> = OsStr::new(&path).encode_wide().chain([0]).collect();
    let mut item = ptr::null_mut();
    let status = unsafe {
        SHCreateItemFromParsingName(wide.as_ptr(), ptr::null_mut(), &SHELL_ITEM, &mut item)
    };
    let item = Com::checked(status, item)?;
    let mut cache = ptr::null_mut();
    let status = unsafe {
        CoCreateInstance(
            &CACHE_CLASS,
            ptr::null_mut(),
            CLSCTX_INPROC_SERVER,
            &CACHE_INTERFACE,
            &mut cache,
        )
    };
    let cache = Com::checked(status, cache)?;
    let mut bitmap = ptr::null_mut();
    let mut cached = 0;
    let status = unsafe {
        (cache.table::<ThumbnailCache>().get_thumbnail)(
            cache.raw(),
            item.raw(),
            256,
            flags,
            &mut bitmap,
            &mut cached,
            ptr::null_mut(),
        )
    };
    let bitmap = Com::checked(status, bitmap)?;
    if flags == WTS_INCACHEONLY {
        ensure!(cached & 2 != 0, "Windows 缩略图未缓存");
    }
    let mut size = SIZE { cx: 0, cy: 0 };
    let mut format = 0;
    let mut handle = ptr::null_mut();
    let vtable = unsafe { bitmap.table::<SharedBitmap>() };
    ensure!(
        unsafe { (vtable.get_size)(bitmap.raw(), &mut size) } >= 0
            && unsafe { (vtable.get_bitmap)(bitmap.raw(), &mut handle) } >= 0
            && !handle.is_null()
            && (1..=1024).contains(&size.cx)
            && (1..=1024).contains(&size.cy),
        "Windows 缩略图尺寸无效"
    );
    let _ = unsafe { (vtable.get_format)(bitmap.raw(), &mut format) };
    let mut info: BITMAPINFO = unsafe { std::mem::zeroed() };
    info.bmiHeader.biSize = std::mem::size_of_val(&info.bmiHeader) as u32;
    info.bmiHeader.biWidth = size.cx;
    info.bmiHeader.biHeight = -size.cy;
    info.bmiHeader.biPlanes = 1;
    info.bmiHeader.biBitCount = 32;
    info.bmiHeader.biCompression = BI_RGB;
    let dc = unsafe { CreateCompatibleDC(ptr::null_mut()) };
    ensure!(!dc.is_null(), "无法创建 Windows 位图设备上下文");
    let mut bgra = vec![0u8; size.cx as usize * size.cy as usize * 4];
    let rows = unsafe {
        GetDIBits(
            dc,
            handle,
            0,
            size.cy as u32,
            bgra.as_mut_ptr().cast(),
            &mut info,
            DIB_RGB_COLORS,
        )
    };
    unsafe { DeleteDC(dc) };
    ensure!(rows == size.cy, "无法读取 Windows 缩略图像素");
    // ISharedBitmap owns the bitmap. Composite premultiplied alpha over white.
    let mut rgb = Vec::with_capacity(bgra.len() / 4 * 3);
    for pixel in bgra.as_chunks::<4>().0 {
        let background = if format == 2 { 255 - pixel[3] } else { 0 };
        for channel in [pixel[2], pixel[1], pixel[0]] {
            rgb.push(channel.saturating_add(background));
        }
    }
    let mut png = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut png, size.cx as u32, size.cy as u32);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.write_header()?.write_image_data(&rgb)?;
    }
    Ok(png)
}

pub(crate) fn cached(path: &Path) -> Option<Vec<u8>> {
    if std::env::var("DOCUMENT_INDEXER_WINDOWS_THUMBNAILS").as_deref() == Ok("0") {
        return None;
    }
    thumbnail(path, WTS_INCACHEONLY).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_windows_shell_cached_thumbnail() -> Result<()> {
        let directory = tempfile::tempdir()?;
        let path = directory.path().join("native.png");
        {
            let file = std::fs::File::create(&path)?;
            let mut encoder = png::Encoder::new(file, 256, 128);
            encoder.set_color(png::ColorType::Rgb);
            encoder.set_depth(png::BitDepth::Eight);
            encoder
                .write_header()?
                .write_image_data(&vec![80; 256 * 128 * 3])?;
        }
        // The production path only reads; this test first primes the real Shell cache.
        let warm = thumbnail(&path, 0)?;
        let cached = thumbnail(&path, WTS_INCACHEONLY)?;
        assert!(!warm.is_empty());
        let image = png::Decoder::new(std::io::Cursor::new(cached)).read_info()?;
        assert!(image.info().width > 0 && image.info().height > 0);
        Ok(())
    }
}
