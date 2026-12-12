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

    #[test]
    fn test_dir_no_preview() {
        let tmp = std::env::temp_dir();
        let d = load(tmp.to_str().unwrap(), true, 0, 0, crate::fs::CAT_FOLDER);
        assert_eq!(d.kind, 0);
    }
}
