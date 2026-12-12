//! 预览面板数据：图片（slint::Image）/ 文本（前 64 KB）/ 元信息
//!
//! 约束：
//! * 文本预览只能读前 [`TEXT_PREVIEW_BYTES`] 字节。库里有 1 GB 的 .log，
//!   整文件 `fs::read` 会直接把内存吃满（曾实际发生）。
//! * 二进制文件（含 NUL 或非法 UTF-8 占比过高）不做文本预览，直接给元信息，
//!   避免 `.wasm` / `.class` 之类被 `from_utf8_lossy` 显示成乱码。

use std::io::Read;
use std::path::Path;

pub const TEXT_PREVIEW_BYTES: usize = 64 * 1024;
pub const MAX_IMAGE_BYTES: u64 = 30 * 1024 * 1024;
/// 前 4 KB 里非法 UTF-8 字节超过该比例即判定为二进制
const BINARY_SAMPLE_BYTES: usize = 4096;
const BINARY_LOSSY_RATIO_NUM: usize = 1;
const BINARY_LOSSY_RATIO_DEN: usize = 10;

/// 图片解码前先看头部尺寸：30 MB 的 JPEG 可能是 10000×10000，
/// 解码成 RGBA 就是 400 MB，且发生在 UI 线程 → 卡死。
pub const MAX_IMAGE_PIXELS: u64 = 24_000_000;

/// 从文件头取图片尺寸（只支持 slint 能直接显示的常见格式）
fn image_dims(bytes: &[u8]) -> Option<(u32, u32)> {
    // PNG: \x89PNG\r\n\x1a\n + IHDR
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") && bytes.len() >= 24 {
        let w = u32::from_be_bytes(bytes[16..20].try_into().ok()?);
        let h = u32::from_be_bytes(bytes[20..24].try_into().ok()?);
        return Some((w, h));
    }
    // GIF: 宽高是小端 16 位
    if bytes.starts_with(b"GIF8") && bytes.len() >= 10 {
        let w = u16::from_le_bytes(bytes[6..8].try_into().ok()?) as u32;
        let h = u16::from_le_bytes(bytes[8..10].try_into().ok()?) as u32;
        return Some((w, h));
    }
    // BMP: BITMAPINFOHEADER，宽高是有符号小端 32 位（高度可为负=top-down）
    if bytes.starts_with(b"BM") && bytes.len() >= 26 {
        let w = i32::from_le_bytes(bytes[18..22].try_into().ok()?);
        let h = i32::from_le_bytes(bytes[22..26].try_into().ok()?);
        return Some((w.unsigned_abs(), h.unsigned_abs()));
    }
    // JPEG: 扫 SOF0..SOF15（除 C4/D8/CC）取高宽
    if bytes.starts_with(&[0xFF, 0xD8]) {
        let mut i = 2usize;
        while i + 9 < bytes.len() {
            if bytes[i] != 0xFF {
                i += 1;
                continue;
            }
            let marker = bytes[i + 1];
            // SOF0-SOF15，排除 DHT(C4)/JPG(C8)/DAC(CC)
            if (0xC0..=0xCF).contains(&marker)
                && !matches!(marker, 0xC4 | 0xC8 | 0xCC)
                && i + 9 < bytes.len()
            {
                let h = u16::from_be_bytes(bytes[i + 5..i + 7].try_into().ok()?) as u32;
                let w = u16::from_be_bytes(bytes[i + 7..i + 9].try_into().ok()?) as u32;
                return Some((w, h));
            }
            let seg_len = u16::from_be_bytes(bytes[i + 2..i + 4].try_into().ok()?) as usize;
            if seg_len < 2 {
                return None;
            }
            i += 2 + seg_len;
        }
    }
    None
}

pub struct PreviewData {
    pub kind: i32, // 0 无/元信息, 1 文本, 2 图片（图片由 UI 线程另行加载）
    pub text: String,
}

impl PreviewData {
    fn meta() -> Self {
        Self {
            kind: 0,
            text: String::new(),
        }
    }
}

/// 只读文件头部，最多 `limit` 字节
fn read_head(p: &Path, limit: usize) -> std::io::Result<Vec<u8>> {
    let f = std::fs::File::open(p)?;
    let mut buf = Vec::with_capacity(limit.min(8 * 1024));
    f.take(limit as u64).read_to_end(&mut buf)?;
    Ok(buf)
}

/// 二进制判定：前 4 KB 出现 NUL，或 UTF-8 合法字符占比过低
fn looks_binary(bytes: &[u8]) -> bool {
    let sample = &bytes[..bytes.len().min(BINARY_SAMPLE_BYTES)];
    if sample.is_empty() {
        return false;
    }
    if sample.contains(&0u8) {
        return true;
    }
    match std::str::from_utf8(sample) {
        Ok(_) => false,
        Err(e) => {
            // 截断在字符中间属于正常情况，不计入损失
            let bad = sample.len() - e.valid_up_to();
            bad * BINARY_LOSSY_RATIO_DEN > sample.len() * BINARY_LOSSY_RATIO_NUM
        }
    }
}

pub fn load(path: &str, is_dir: bool, size: i64, mtime: i64, category: i32) -> PreviewData {
    let _ = mtime;
    if is_dir {
        return PreviewData::meta();
    }
    let p = Path::new(path);
    let Ok(md) = std::fs::metadata(p) else {
        return PreviewData::meta();
    };
    let len = md.len();
    if category == crate::fs::CAT_IMAGE && len > 0 && len <= MAX_IMAGE_BYTES {
        // 先读 64 KB 头部探测像素尺寸：超限就不交给 UI 线程解码
        if let Ok(head) = read_head(p, TEXT_PREVIEW_BYTES)
            && let Some((w, h)) = image_dims(&head)
            && (w as u64) * (h as u64) > MAX_IMAGE_PIXELS
        {
            return PreviewData::meta();
        }
        // 图片由 UI 线程用 slint::Image::load_from_path 加载（Image 非 Send）
        return PreviewData {
            kind: 2,
            text: String::new(),
        };
    }
    if matches!(
        category,
        crate::fs::CAT_NOTE | crate::fs::CAT_CODE | crate::fs::CAT_CONFIG
    ) && len > 0
    {
        // 文本类（note/code/config）按文本预览：只读头部，不整文件入内存
        let Ok(bytes) = read_head(p, TEXT_PREVIEW_BYTES) else {
            return PreviewData::meta();
        };
        if looks_binary(&bytes) {
            return PreviewData::meta();
        }
        let mut slice = bytes.as_slice();
        // 去 BOM
        if slice.starts_with(&[0xEF, 0xBB, 0xBF]) {
            slice = &slice[3..];
        }
        // 截断点落在多字节字符中间时 `from_utf8_lossy` 会补一个替换符，
        // 这里按字符边界回退（最多回退 3 字节），避免预览尾部出现乱码菱形
        let mut end = slice.len();
        while end > 0 && std::str::from_utf8(&slice[..end]).is_err() {
            end -= 1;
        }
        let slice = if std::str::from_utf8(slice).is_ok() {
            slice
        } else {
            &slice[..end]
        };
        let mut text = String::from_utf8_lossy(slice).into_owned();
        if len > TEXT_PREVIEW_BYTES as u64 {
            text.push_str("\n\n…（已截断，仅显示前 64 KB）");
        }
        return PreviewData { kind: 1, text };
    }
    let _ = size;
    PreviewData::meta()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmpdir(tag: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("wfm_prev_{}_{}", std::process::id(), tag));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn test_text_preview_truncate() {
        let tmp = tmpdir("trunc");
        let f = tmp.join("a.txt");
        std::fs::write(&f, vec![b'a'; 100]).unwrap();
        let d = load(f.to_str().unwrap(), false, 100, 0, crate::fs::CAT_NOTE);
        assert_eq!(d.kind, 1);
        assert!(d.text.starts_with('a'));
        std::fs::write(&f, vec![0xEF, 0xBB, 0xBF, b'h', b'i']).unwrap();
        let d = load(f.to_str().unwrap(), false, 5, 0, crate::fs::CAT_NOTE);
        assert_eq!(d.text, "hi");
        std::fs::remove_dir_all(&tmp).unwrap();
    }

    /// 回归：大文件只读前 64 KB（旧实现 `fs::read` 整文件入内存）
    #[test]
    fn test_large_text_reads_only_head() {
        let tmp = tmpdir("big");
        let f = tmp.join("big.log");
        // 8 MB：旧实现会整份读进内存，新实现只应读 64 KB
        std::fs::write(&f, vec![b'x'; 8 * 1024 * 1024]).unwrap();
        let d = load(f.to_str().unwrap(), false, 0, 0, crate::fs::CAT_NOTE);
        assert_eq!(d.kind, 1);
        // 64 KB 正文 + 截断提示
        assert!(d.text.starts_with(&"x".repeat(1024)), "正文头部应完整保留");
        assert!(d.text.contains("已截断"), "应带截断提示");
        let body = d.text.split('\n').next().unwrap();
        assert_eq!(body.len(), TEXT_PREVIEW_BYTES, "只应读取前 64 KB");
        std::fs::remove_dir_all(&tmp).unwrap();
    }

    #[test]
    fn test_binary_not_previewed_as_text() {
        let tmp = tmpdir("bin");
        let f = tmp.join("a.wasm");
        // NUL 字节 → 判定二进制
        std::fs::write(&f, [0x00, 0x61, 0x73, 0x6D, 0x00, 0x01]).unwrap();
        let d = load(f.to_str().unwrap(), false, 6, 0, crate::fs::CAT_CODE);
        assert_eq!(d.kind, 0, "含 NUL 的文件不应走文本预览");
        // 纯文本仍可预览
        std::fs::write(&f, "fn main() {}").unwrap();
        let d = load(f.to_str().unwrap(), false, 12, 0, crate::fs::CAT_CODE);
        assert_eq!(d.kind, 1);
        std::fs::remove_dir_all(&tmp).unwrap();
    }

    /// 截断落在多字节字符中间时不得产生替换符（中文日志按 64 KB 切开很常见）
    #[test]
    fn test_multibyte_boundary_no_replacement_char() {
        let tmp = tmpdir("mb");
        let f = tmp.join("cn.txt");
        // 3 字节汉字，构造长度使第 64 KB 恰好切在字符中间
        let unit = "汉".repeat(TEXT_PREVIEW_BYTES / 3 + 10);
        std::fs::write(&f, unit.as_bytes()).unwrap();
        let d = load(f.to_str().unwrap(), false, 0, 0, crate::fs::CAT_NOTE);
        assert_eq!(d.kind, 1);
        assert!(
            !d.text.contains('\u{FFFD}'),
            "截断处出现替换符：尾部={:?}",
            &d.text[d.text.len().saturating_sub(8)..]
        );
        std::fs::remove_dir_all(&tmp).unwrap();
    }

    /// 图片头尺寸探测：超大像素图必须在 UI 线程解码前掐掉
    #[test]
    fn test_image_dims_and_huge_image_rejected() {
        // 构造一个 5000×5000 的 PNG 头部（IHDR）
        let mut png = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        png.extend_from_slice(&13u32.to_be_bytes());
        png.extend_from_slice(b"IHDR");
        png.extend_from_slice(&5000u32.to_be_bytes());
        png.extend_from_slice(&5000u32.to_be_bytes());
        png.extend_from_slice(&[8, 6, 0, 0, 0]);
        assert_eq!(image_dims(&png), Some((5000, 5000)));
        const { assert!(5000u64 * 5000 > MAX_IMAGE_PIXELS) };

        // 小图：200×100 应能解析且不超限
        let mut small = png.clone();
        small[16..20].copy_from_slice(&200u32.to_be_bytes());
        small[20..24].copy_from_slice(&100u32.to_be_bytes());
        assert_eq!(image_dims(&small), Some((200, 100)));

        // 写盘走完整链路：超限 → 不给图片预览（kind 0）
        let tmp = std::env::temp_dir().join(format!("wfm_huge_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let f = tmp.join("huge.png");
        std::fs::write(&f, &png).unwrap();
        let d = load(f.to_str().unwrap(), false, 0, 0, crate::fs::CAT_IMAGE);
        assert_eq!(d.kind, 0, "超大像素图不应交给 UI 线程解码");
        std::fs::write(&f, &small).unwrap();
        let d = load(f.to_str().unwrap(), false, 0, 0, crate::fs::CAT_IMAGE);
        assert_eq!(d.kind, 2, "小图应按图片预览");
        std::fs::remove_dir_all(&tmp).unwrap();
    }

    /// GIF / BMP / JPEG 头解析（文件管理器里三种都常见）
    #[test]
    fn test_image_dims_other_formats() {
        // GIF 320×240
        let mut gif = b"GIF89a".to_vec();
        gif.extend_from_slice(&320u16.to_le_bytes());
        gif.extend_from_slice(&240u16.to_le_bytes());
        gif.extend_from_slice(&[0, 0, 0]);
        assert_eq!(image_dims(&gif), Some((320, 240)));

        // BMP 1024×768（高度取绝对值）
        let mut bmp = b"BM".to_vec();
        bmp.extend_from_slice(&[0u8; 16]);
        bmp.extend_from_slice(&1024i32.to_le_bytes());
        bmp.extend_from_slice(&(-768i32).to_le_bytes());
        assert_eq!(image_dims(&bmp), Some((1024, 768)));

        // JPEG：SOI + APP0 段 + SOF0(高 600 宽 800)
        let mut jpg = vec![0xFF, 0xD8];
        jpg.extend_from_slice(&[0xFF, 0xE0, 0x00, 0x04, 0x00, 0x00]); // APP0 段长 4
        jpg.extend_from_slice(&[0xFF, 0xC0, 0x00, 0x11, 0x08]);
        jpg.extend_from_slice(&600u16.to_be_bytes());
        jpg.extend_from_slice(&800u16.to_be_bytes());
        jpg.extend_from_slice(&[0x03, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(image_dims(&jpg), Some((800, 600)));

        // 非图片内容 → None
        assert_eq!(image_dims(b"hello world"), None);
    }

    #[test]
    fn test_dir_no_preview() {
        let tmp = std::env::temp_dir();
        let d = load(tmp.to_str().unwrap(), true, 0, 0, crate::fs::CAT_FOLDER);
        assert_eq!(d.kind, 0);
    }
}
