//! Process paths/names, version-resource descriptions, exe icons → PNG, elevation.

use std::collections::HashMap;
use std::ffi::c_void;

use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::Graphics::Gdi::{
    DeleteObject, GetDC, GetDIBits, GetObjectW, ReleaseDC, BITMAP, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
    DIB_RGB_COLORS, HGDIOBJ,
};
use windows::Win32::Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY};
use windows::Win32::Storage::FileSystem::{
    GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW, FILE_FLAGS_AND_ATTRIBUTES,
};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Threading::{
    GetCurrentProcess, OpenProcess, OpenProcessToken, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Shell::{SHGetFileInfoW, SHFILEINFOW, SHGFI_ICON, SHGFI_LARGEICON};
use windows::Win32::UI::WindowsAndMessaging::{DestroyIcon, GetIconInfo, PrivateExtractIconsW, HICON, ICONINFO};

use crate::registry::wide;

// ------------------------------------------------------------------ processes

pub fn process_path(pid: u32) -> Option<String> {
    if pid == 0 || pid == 4 {
        return None;
    }
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = vec![0u16; 2048];
        let mut len = buf.len() as u32;
        let r = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len);
        let _ = CloseHandle(h);
        r.ok()?;
        let s = String::from_utf16_lossy(&buf[..(len as usize).min(buf.len())]);
        if s.is_empty() {
            None
        } else {
            Some(s)
        }
    }
}

/// (pid, exe file name) of every running process (Toolhelp snapshot).
pub fn process_list() -> Vec<(u32, String)> {
    let mut out = Vec::new();
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return out };
        let mut e = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        if Process32FirstW(snap, &mut e).is_ok() {
            loop {
                let n = e.szExeFile.iter().position(|c| *c == 0).unwrap_or(e.szExeFile.len());
                out.push((e.th32ProcessID, String::from_utf16_lossy(&e.szExeFile[..n])));
                if Process32NextW(snap, &mut e).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
    }
    out
}

pub fn process_paths() -> HashMap<u32, String> {
    process_list().into_iter().filter_map(|(pid, _)| process_path(pid).map(|p| (pid, p))).collect()
}

pub fn process_exe_names() -> HashMap<u32, String> {
    process_list().into_iter().collect()
}

// ------------------------------------------------------------------ version resource

pub fn file_description(path: &str) -> Option<String> {
    let wz = wide(path);
    unsafe {
        let size = GetFileVersionInfoSizeW(PCWSTR(wz.as_ptr()), None);
        if size == 0 {
            return None;
        }
        let mut data = vec![0u8; size as usize];
        GetFileVersionInfoW(PCWSTR(wz.as_ptr()), None, size, data.as_mut_ptr() as *mut c_void).ok()?;
        let mut langs: Vec<(u16, u16)> = Vec::new();
        let mut p: *mut c_void = std::ptr::null_mut();
        let mut len: u32 = 0;
        let tkey = wide(r"\VarFileInfo\Translation");
        if VerQueryValueW(data.as_ptr() as *const c_void, PCWSTR(tkey.as_ptr()), &mut p, &mut len).as_bool() && !p.is_null()
        {
            let n = (len as usize) / 4;
            let s = std::slice::from_raw_parts(p as *const u16, n * 2);
            for i in 0..n {
                langs.push((s[2 * i], s[2 * i + 1]));
            }
        }
        langs.extend([(0x0409, 0x04b0), (0x0409, 0x04e4), (0x0000, 0x04b0)]);
        for (lang, cp) in langs {
            let key = wide(&format!(r"\StringFileInfo\{lang:04x}{cp:04x}\FileDescription"));
            let mut p: *mut c_void = std::ptr::null_mut();
            let mut len: u32 = 0;
            if VerQueryValueW(data.as_ptr() as *const c_void, PCWSTR(key.as_ptr()), &mut p, &mut len).as_bool()
                && !p.is_null()
                && len > 0
            {
                let s = std::slice::from_raw_parts(p as *const u16, len as usize);
                let n = s.iter().position(|c| *c == 0).unwrap_or(s.len());
                let v = String::from_utf16_lossy(&s[..n]).trim().to_string();
                if !v.is_empty() {
                    return Some(v);
                }
            }
        }
    }
    None
}

fn file_stem(path: &str) -> String {
    let name = path.rsplit(['\\', '/']).next().unwrap_or(path);
    let stem = match name.rfind('.') {
        Some(i) if i > 0 => &name[..i],
        _ => name,
    };
    if stem.is_empty() {
        path.to_string()
    } else {
        stem.to_string()
    }
}

pub fn app_display_name(path: &str) -> String {
    if path.trim().is_empty() {
        return String::new();
    }
    file_description(path).unwrap_or_else(|| file_stem(path))
}

// ------------------------------------------------------------------ icons

fn extract_icon(path: &str, size: u32) -> Option<HICON> {
    let w: Vec<u16> = path.encode_utf16().collect();
    if w.len() < 260 {
        let mut buf = [0u16; 260];
        buf[..w.len()].copy_from_slice(&w);
        let mut icons = [HICON::default()];
        let n = unsafe { PrivateExtractIconsW(&buf, 0, size as i32, size as i32, Some(&mut icons), None, 0) };
        if n != 0 && n != u32::MAX && !icons[0].0.is_null() {
            return Some(icons[0]);
        }
    }
    // fallback: the shell's icon for the file (generic exe icon when it has none)
    let wz = wide(path);
    let mut sfi = SHFILEINFOW::default();
    unsafe {
        let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);
        let r = SHGetFileInfoW(
            PCWSTR(wz.as_ptr()),
            FILE_FLAGS_AND_ATTRIBUTES(0),
            Some(&mut sfi),
            std::mem::size_of::<SHFILEINFOW>() as u32,
            SHGFI_ICON | SHGFI_LARGEICON,
        );
        if hr.is_ok() {
            CoUninitialize();
        }
        if r != 0 && !sfi.hIcon.0.is_null() {
            return Some(sfi.hIcon);
        }
    }
    None
}

fn encode_png(rgba: &[u8], w: u32, h: u32) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, w, h);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut wr = enc.write_header().ok()?;
        wr.write_image_data(rgba).ok()?;
        wr.finish().ok()?;
    }
    Some(out)
}

unsafe fn dib_32(hdc: windows::Win32::Graphics::Gdi::HDC, bmp: windows::Win32::Graphics::Gdi::HBITMAP, w: i32, h: i32) -> Option<Vec<u8>> {
    let mut bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h, // top-down
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut px = vec![0u8; (w * h * 4) as usize];
    let lines = GetDIBits(hdc, bmp, 0, h as u32, Some(px.as_mut_ptr() as *mut c_void), &mut bmi, DIB_RGB_COLORS);
    if lines == h {
        Some(px)
    } else {
        None
    }
}

fn icon_to_png(hicon: HICON) -> Option<Vec<u8>> {
    unsafe {
        let mut ii = ICONINFO::default();
        GetIconInfo(hicon, &mut ii).ok()?;
        let result = (|| {
            if ii.hbmColor.0.is_null() {
                return None; // monochrome icon — not worth supporting
            }
            let mut bm = BITMAP::default();
            if GetObjectW(
                HGDIOBJ(ii.hbmColor.0),
                std::mem::size_of::<BITMAP>() as i32,
                Some(&mut bm as *mut BITMAP as *mut c_void),
            ) == 0
            {
                return None;
            }
            let (w, h) = (bm.bmWidth, bm.bmHeight);
            if w <= 0 || h <= 0 || w > 512 || h > 512 {
                return None;
            }
            let hdc = GetDC(None);
            let mut px = dib_32(hdc, ii.hbmColor, w, h);
            if let Some(px) = px.as_mut() {
                // 32-bpp BGRA pixels: offset i = pixel start
                let has_alpha = (0..px.len()).step_by(4).any(|i| px[i + 3] != 0);
                if !has_alpha {
                    // legacy icon: alpha from the AND mask (1 = transparent)
                    let mask = if ii.hbmMask.0.is_null() { None } else { dib_32(hdc, ii.hbmMask, w, h) };
                    for i in (0..px.len()).step_by(4) {
                        px[i + 3] = match &mask {
                            Some(m) if m[i] != 0 => 0,
                            _ => 255,
                        };
                    }
                }
                for i in (0..px.len()).step_by(4) {
                    px.swap(i, i + 2); // BGRA → RGBA
                }
            }
            ReleaseDC(None, hdc);
            encode_png(&px?, w as u32, h as u32)
        })();
        if !ii.hbmColor.0.is_null() {
            let _ = DeleteObject(HGDIOBJ(ii.hbmColor.0));
        }
        if !ii.hbmMask.0.is_null() {
            let _ = DeleteObject(HGDIOBJ(ii.hbmMask.0));
        }
        result
    }
}

pub fn exe_icon_png(path: &str, size: u32) -> Option<Vec<u8>> {
    if path.trim().is_empty() || !std::path::Path::new(path).exists() {
        return None;
    }
    let size = size.clamp(16, 256);
    let hicon = extract_icon(path, size)?;
    let png = icon_to_png(hicon);
    unsafe {
        let _ = DestroyIcon(hicon);
    }
    png
}

// ------------------------------------------------------------------ elevation

pub fn is_elevated() -> bool {
    unsafe {
        let mut token = HANDLE::default();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token).is_err() {
            return false;
        }
        let mut elev = TOKEN_ELEVATION::default();
        let mut ret = 0u32;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            Some(&mut elev as *mut TOKEN_ELEVATION as *mut c_void),
            std::mem::size_of::<TOKEN_ELEVATION>() as u32,
            &mut ret,
        )
        .is_ok();
        let _ = CloseHandle(token);
        ok && elev.TokenIsElevated != 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stem_fallback() {
        assert_eq!(file_stem(r"C:\Program Files (x86)\Steam\steam.exe"), "steam");
        assert_eq!(file_stem(r"C:\x\noext"), "noext");
        assert_eq!(file_stem("cs2.exe"), "cs2");
        assert_eq!(app_display_name(""), "");
        // non-existent file → stem
        assert_eq!(app_display_name(r"C:\definitely\not\here\Foo.exe"), "Foo");
    }

    #[test]
    fn png_encoder_roundtrip() {
        let px = vec![255u8; 4 * 4 * 4];
        let png = encode_png(&px, 4, 4).unwrap();
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
    }
}
