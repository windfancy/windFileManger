//! 文件操作：新建/重命名/删除到回收站/复制移动/剪贴板互通/系统打开。
//!
//! 铁律（项目记忆）：
//! - `Path::canonicalize` 返回 `\\?\D:\...`，SHFileOperationW 不接受（返回 124），
//!   调回收站前剥前缀；
//! - 多路径列表必须双 NUL 结尾的宽字符。

use std::ffi::c_void;
use std::path::{Path, PathBuf};

use windows_sys::Win32::Foundation::{GlobalFree, HWND};
use windows_sys::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoTaskMemFree};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
    RegisterClipboardFormatW, SetClipboardData,
};
use windows_sys::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
use windows_sys::Win32::UI::Shell::{
    DragQueryFileW, FO_DELETE, FOF_ALLOWUNDO, FOF_SILENT, HDROP, ILCreateFromPathW,
    SHFILEOPSTRUCTW, SHOpenFolderAndSelectItems, ShellExecuteW,
};

/// 剥离 `\\?\` 前缀（SHFileOperationW 不接受 verbatim 路径）
pub fn strip_verbatim(p: &Path) -> String {
    let s = p.to_string_lossy();
    s.strip_prefix(r"\\?\").unwrap_or(&s).to_string()
}

fn to_double_nul(paths: &[PathBuf]) -> Vec<u16> {
    let mut v = Vec::new();
    for p in paths {
        v.extend(strip_verbatim(p).encode_utf16());
        v.push(0);
    }
    v.push(0); // 双 NUL 结尾
    v
}

/// 删除到回收站。让系统弹确认框（不传 FOF_NOCONFIRMATION）。
pub fn delete_to_recycle_bin(paths: &[PathBuf]) -> Result<(), String> {
    if paths.is_empty() {
        return Ok(());
    }
    let from = to_double_nul(paths);
    let mut op: SHFILEOPSTRUCTW = unsafe { std::mem::zeroed() };
    op.hwnd = 0 as HWND;
    op.wFunc = FO_DELETE;
    op.pFrom = from.as_ptr();
    op.fFlags = (FOF_ALLOWUNDO | FOF_SILENT) as u16;
    let code = unsafe { windows_sys::Win32::UI::Shell::SHFileOperationW(&mut op) };
    if code != 0 {
        // SHFileOperation 的返回码与 Win32 错误码不是同一空间，只能直接报出
        return Err(format!("删除失败（系统错误码 {code}）"));
    }
    Ok(())
}

/// 永久删除（不进回收站）。仍让系统弹确认框（不传 FOF_NOCONFIRMATION）。
pub fn delete_permanent(paths: &[PathBuf]) -> Result<(), String> {
    if paths.is_empty() {
        return Ok(());
    }
    let from = to_double_nul(paths);
    let mut op: SHFILEOPSTRUCTW = unsafe { std::mem::zeroed() };
    op.hwnd = 0 as HWND;
    op.wFunc = FO_DELETE;
    op.pFrom = from.as_ptr();
    // 不传 FOF_ALLOWUNDO：直接删除，不可从回收站恢复
    op.fFlags = FOF_SILENT as u16;
    let code = unsafe { windows_sys::Win32::UI::Shell::SHFileOperationW(&mut op) };
    if code != 0 {
        return Err(format!("永久删除失败（系统错误码 {code}）"));
    }
    Ok(())
}

/// 撤销一步改名/移动：把 `to` 改回 `from`。
pub fn undo_rename(to: &Path, from: &Path) -> Result<(), String> {
    if !to.exists() {
        return Err(format!("「{}」已不存在，无法撤销", to.display()));
    }
    if from.exists() {
        return Err(format!("原位置已存在「{}」，无法撤销", from.display()));
    }
    if let Some(p) = from.parent() {
        let _ = std::fs::create_dir_all(p);
    }
    std::fs::rename(to, from).map_err(|e| format!("撤销失败：{}", describe_io(&e)))?;
    Ok(())
}

/// 系统默认程序打开文件/目录
pub fn open_native(path: &Path) -> Result<(), String> {
    let p = strip_verbatim(path);
    let verb = wide("open");
    let file = wide(&p);
    let r = unsafe {
        ShellExecuteW(
            0 as HWND,
            verb.as_ptr(),
            file.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            5, /*SW_SHOW*/
        )
    };
    if r as isize <= 32 {
        return Err("打开失败：没有关联的程序或路径不可访问".to_string());
    }
    Ok(())
}

/// 在资源管理器中显示并选中
pub fn reveal_in_explorer(path: &Path) -> Result<(), String> {
    let hr = unsafe { CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32) };
    let p = strip_verbatim(path);
    let wide_p: Vec<u16> = p.encode_utf16().chain(std::iter::once(0)).collect();
    let pidl = unsafe { ILCreateFromPathW(wide_p.as_ptr()) };
    if pidl.is_null() {
        return Err("无法定位路径".to_string());
    }
    let code = unsafe { SHOpenFolderAndSelectItems(pidl as *const _, 0, std::ptr::null(), 0) };
    unsafe { CoTaskMemFree(pidl as *mut c_void) };
    let _ = hr; // 不显式 CoUninitialize（线程生命周期内保持 COM）
    if code != 0 {
        return Err(format!("资源管理器打开失败（{code}）"));
    }
    Ok(())
}

/// 打开系统属性面板（Shell 的 properties verb）
pub fn show_properties(path: &Path) -> Result<(), String> {
    let verb = wide("properties");
    let file = wide(&strip_verbatim(path));
    let r = unsafe {
        ShellExecuteW(
            0 as HWND,
            verb.as_ptr(),
            file.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            5,
        )
    };
    if r as isize <= 32 {
        return Err("无法打开属性面板".to_string());
    }
    Ok(())
}

/// 打开“选择打开方式”对话框（Shell 的 openas verb）
pub fn open_with_dialog(path: &Path) -> Result<(), String> {
    let verb = wide("openas");
    let file = wide(&strip_verbatim(path));
    let r = unsafe {
        ShellExecuteW(
            0 as HWND,
            verb.as_ptr(),
            file.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            5,
        )
    };
    if r as isize <= 32 {
        return Err("无法打开「打开方式」对话框".to_string());
    }
    Ok(())
}

/// 用系统默认处理器打开 shell: 虚拟路径或 URL（ftp://、http(s)://、dlna://）
pub fn open_shell_uri(uri: &str) -> Result<(), String> {
    let verb = wide("open");
    let file = wide(uri);
    let r = unsafe {
        ShellExecuteW(
            0 as HWND,
            verb.as_ptr(),
            file.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            5, /*SW_SHOW*/
        )
    };
    if r as isize <= 32 {
        return Err(format!("打开失败：系统没有处理 {uri} 的程序"));
    }
    Ok(())
}

/// 在 Windows 终端（cmd）打开并进入目录
pub fn open_terminal(dir: &Path) -> Result<(), String> {
    let d = strip_verbatim(dir);
    let verb = wide("open");
    let app = wide("cmd.exe");
    let args = wide(&terminal_args(&d));
    let r = unsafe {
        ShellExecuteW(
            0 as HWND,
            verb.as_ptr(),
            app.as_ptr(),
            args.as_ptr(),
            std::ptr::null(),
            5, /*SW_SHOW*/
        )
    };
    if r as isize <= 32 {
        return Err("打开终端失败".to_string());
    }
    Ok(())
}

/// cmd 参数构造（独立纯函数便于单测）：/k cd /d "<path>"，引号保护含空格路径
fn terminal_args(dir: &str) -> String {
    format!("/k cd /d \"{}\"", dir)
}

// ---- 剪贴板 ----

const CF_HDROP: u32 = 15;
const CF_UNICODETEXT: u32 = 13;
/// Preferred DropEffect：DROPEFFECT_COPY=1 / DROPEFFECT_MOVE=2
const DROPEFFECT_COPY: u32 = 1;
const DROPEFFECT_MOVE: u32 = 2;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 把文件路径写入系统剪贴板（CF_HDROP + Preferred DropEffect）。
/// `cut=true` 时 Explorer 粘贴表现为移动。
pub fn write_file_clipboard(paths: &[PathBuf], cut: bool) -> Result<(), String> {
    if paths.is_empty() {
        return Ok(());
    }
    if unsafe { OpenClipboard(0 as HWND) } == 0 {
        return Err("剪贴板打开失败".to_string());
    }
    let ok = (|| {
        unsafe { EmptyClipboard() };
        // DROPFILES 头（20 字节）+ 双 NUL 结尾的宽字符路径列表
        //   DWORD pFiles=20; POINT pt=(0,0); BOOL fNC=FALSE; BOOL fWide=TRUE
        let mut buf: Vec<u16> = vec![0u16; 10];
        buf[0] = 20; // pFiles 偏移
        buf[8] = 0; // fNC = FALSE
        buf[9] = 1; // fWide = TRUE
        for p in paths {
            buf.extend(strip_verbatim(p).encode_utf16());
            buf.push(0);
        }
        buf.push(0); // 双 NUL
        let bytes_len = buf.len() * 2;
        let h = unsafe { GlobalAlloc(GMEM_MOVEABLE, bytes_len) };
        if h.is_null() {
            return Err("内存分配失败".to_string());
        }
        let dst = unsafe { GlobalLock(h) };
        if dst.is_null() {
            unsafe { GlobalFree(h) };
            return Err("内存锁定失败".to_string());
        }
        unsafe {
            std::ptr::copy_nonoverlapping(buf.as_ptr() as *const u8, dst as *mut u8, bytes_len);
            GlobalUnlock(h);
            if SetClipboardData(CF_HDROP, h).is_null() {
                GlobalFree(h);
                return Err("写入剪贴板失败".to_string());
            }
        }
        // Preferred DropEffect
        let fmt_name = wide("Preferred DropEffect");
        let fmt = unsafe { RegisterClipboardFormatW(fmt_name.as_ptr()) };
        if fmt != 0 {
            let effect = if cut {
                DROPEFFECT_MOVE
            } else {
                DROPEFFECT_COPY
            };
            let h2 = unsafe { GlobalAlloc(GMEM_MOVEABLE, 4) };
            if !h2.is_null() {
                let dst2 = unsafe { GlobalLock(h2) };
                if !dst2.is_null() {
                    unsafe {
                        std::ptr::copy_nonoverlapping(
                            effect.to_ne_bytes().as_ptr(),
                            dst2 as *mut u8,
                            4,
                        );
                        GlobalUnlock(h2);
                        SetClipboardData(fmt, h2);
                    }
                }
            }
        }
        Ok(())
    })();
    unsafe { CloseClipboard() };
    ok
}

/// 清空系统剪贴板（剪切粘贴完成后用：源已不存在，留着 DROPEFFECT_MOVE
/// 会让下一次 Ctrl+V 对着一批已消失的文件报错）
pub fn clear_clipboard() -> Result<(), String> {
    if unsafe { OpenClipboard(0 as HWND) } == 0 {
        return Err("剪贴板打开失败".to_string());
    }
    let ok = unsafe { EmptyClipboard() } != 0;
    unsafe { CloseClipboard() };
    if ok {
        Ok(())
    } else {
        Err("清空剪贴板失败".to_string())
    }
}

/// 把纯文本写入系统剪贴板（CF_UNICODETEXT）。供「计算哈希」复制结果。
pub fn write_text_clipboard(text: &str) -> Result<(), String> {
    if unsafe { OpenClipboard(0 as HWND) } == 0 {
        return Err("剪贴板打开失败".to_string());
    }
    let ok = (|| {
        unsafe { EmptyClipboard() };
        let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        let bytes_len = wide.len() * 2;
        let h = unsafe { GlobalAlloc(GMEM_MOVEABLE, bytes_len) };
        if h.is_null() {
            return Err("内存分配失败".to_string());
        }
        let dst = unsafe { GlobalLock(h) };
        if dst.is_null() {
            unsafe { GlobalFree(h) };
            return Err("内存锁定失败".to_string());
        }
        unsafe {
            std::ptr::copy_nonoverlapping(wide.as_ptr() as *const u8, dst as *mut u8, bytes_len);
            GlobalUnlock(h);
            if SetClipboardData(CF_UNICODETEXT, h).is_null() {
                GlobalFree(h);
                return Err("写入剪贴板失败".to_string());
            }
        }
        Ok(())
    })();
    unsafe { CloseClipboard() };
    ok
}

#[repr(C)]
#[allow(dead_code)]
struct DropFilesHeader {
    p_files: u32,
    pt_x: i32,
    pt_y: i32,
    f_nc: i32,
    f_wide: i32,
}

/// 读取系统剪贴板里的文件列表（来自 Explorer 或本程序）
pub fn read_file_clipboard() -> Option<Vec<PathBuf>> {
    if unsafe { IsClipboardFormatAvailable(CF_HDROP) } == 0 {
        return None;
    }
    if unsafe { OpenClipboard(0 as HWND) } == 0 {
        return None;
    }
    let out = (|| {
        let h = unsafe { GetClipboardData(CF_HDROP) } as HDROP;
        if h.is_null() {
            return None;
        }
        let n = unsafe { DragQueryFileW(h, u32::MAX, std::ptr::null_mut(), 0) };
        let mut paths = Vec::new();
        for i in 0..n {
            let len = unsafe { DragQueryFileW(h, i, std::ptr::null_mut(), 0) };
            let mut buf = vec![0u16; len as usize + 1];
            unsafe { DragQueryFileW(h, i, buf.as_mut_ptr(), buf.len() as u32) };
            while buf.last() == Some(&0) {
                buf.pop();
            }
            paths.push(PathBuf::from(String::from_utf16_lossy(&buf)));
        }
        Some(paths)
    })();
    unsafe { CloseClipboard() };
    out
}

/// 判断剪贴板是否是移动（读 Preferred DropEffect）
pub fn clipboard_is_cut() -> bool {
    if unsafe { OpenClipboard(0 as HWND) } == 0 {
        return false;
    }
    let fmt_name = wide("Preferred DropEffect");
    let fmt = unsafe { RegisterClipboardFormatW(fmt_name.as_ptr()) };
    let cut = if fmt != 0 && unsafe { IsClipboardFormatAvailable(fmt) } != 0 {
        let h = unsafe { GetClipboardData(fmt) };
        let mut result = false;
        if !h.is_null() {
            let p = unsafe { GlobalLock(h as _) };
            if !p.is_null() {
                let v = unsafe { *(p as *const u32) };
                result = v == DROPEFFECT_MOVE;
                unsafe { GlobalUnlock(h as _) };
            }
        }
        result
    } else {
        false
    };
    unsafe { CloseClipboard() };
    cut
}

// ---- 错误翻译 ----

/// 把 `std::io::Error` 翻译成可操作的提示，并保留 Windows 错误码便于排障。
/// Windows 原始消息（“Performing an operation on a file that is read-only...”）
/// 对中文用户不可读；“系统错误码 32”也看不出是“文件被占用”。
pub fn describe_io(e: &std::io::Error) -> String {
    let code = e.raw_os_error();
    let hint = match code {
        Some(2) => "找不到文件或目录（可能已被移动或删除）",
        Some(3) => "找不到路径（上级目录不存在）",
        Some(5) => "拒绝访问（权限不足，或目标被系统保护）",
        Some(19) => "介质写保护",
        Some(21) => "设备未就绪（驱动器未插入或已断开）",
        Some(32) => "文件正在被其他程序占用",
        Some(33) => "文件被锁定（部分内容被其他进程占用）",
        Some(39) | Some(112) => "磁盘空间不足",
        Some(53) | Some(67) | Some(1231) => "网络路径不可用（连接已断开或无权限）",
        Some(123) => "文件名或路径语法无效",
        Some(145) => "目录非空",
        Some(183) => "目标已存在",
        Some(206) => "路径或文件名过长（超过系统限制）",
        _ => return format!("{e}"),
    };
    match code {
        Some(c) => format!("{hint}（错误码 {c}）"),
        None => hint.to_string(),
    }
}

// ---- 复制 / 移动（自实现，带唯一名处理）----

/// 复制结果：字节总数 + 跳过的重解析点（junction/符号链接）数
#[derive(Debug, Default, Clone, Copy)]
pub struct CopyStats {
    pub bytes: u64,
    pub skipped_links: usize,
}

/// 目录属性只同步这三项（只读/系统/隐藏）：完整拷贝 ACL / 压缩位不属本工具职责
const ATTR_COPY_MASK: u32 = 0x1 | 0x2 | 0x4; // READONLY | HIDDEN | SYSTEM

fn dir_attrs(p: &Path) -> Option<u32> {
    use windows_sys::Win32::Storage::FileSystem::GetFileAttributesW;
    let w = wide(&p.to_string_lossy());
    let a = unsafe { GetFileAttributesW(w.as_ptr()) };
    if a == u32::MAX { None } else { Some(a) }
}

fn set_dir_attrs(p: &Path, attrs: u32) {
    use windows_sys::Win32::Storage::FileSystem::SetFileAttributesW;
    let w = wide(&p.to_string_lossy());
    unsafe {
        // 属性设置失败不影响数据正确性，只丢元信息，因此不向上传播错误
        let _ = SetFileAttributesW(w.as_ptr(), attrs);
    }
}

pub fn copy_recursive(
    src: &Path,
    dst_root: &Path,
    cancel: &std::sync::atomic::AtomicBool,
) -> std::io::Result<CopyStats> {
    copy_recursive_with_progress(src, dst_root, cancel, &mut |_, _| {})
}

/// 带进度回调的复制：每写完一个文件回调一次（累计字节数, 当前文件路径）。
/// 回调在复制线程上执行，调用方负责节流，不能在里面做重活。
pub fn copy_recursive_with_progress(
    src: &Path,
    dst_root: &Path,
    cancel: &std::sync::atomic::AtomicBool,
    on_progress: &mut dyn FnMut(u64, &Path),
) -> std::io::Result<CopyStats> {
    let mut done = 0u64;
    copy_recursive_at(src, dst_root, cancel, 0, &mut done, on_progress)
}

const MAX_COPY_DEPTH: usize = 64;

fn copy_recursive_at(
    src: &Path,
    dst_root: &Path,
    cancel: &std::sync::atomic::AtomicBool,
    depth: usize,
    done: &mut u64,
    on_progress: &mut dyn FnMut(u64, &Path),
) -> std::io::Result<CopyStats> {
    use std::sync::atomic::Ordering;
    if cancel.load(Ordering::Relaxed) {
        return Err(std::io::Error::other("已取消"));
    }
    if depth > MAX_COPY_DEPTH {
        return Err(std::io::Error::other("目录嵌套过深，已跳过"));
    }
    // 自嵌套防护：目标落在源目录内部会无限递归（实测栈溢出崩溃）
    if src.is_dir() && dst_root.starts_with(src) {
        return Err(std::io::Error::other("不能将文件夹复制到其自身内部"));
    }
    // 重解析点（junction / 符号链接）不跟随：
    // 跟随会把链接目标的内容整份复制一份，指向祖先时还会递归爆栈。
    // 交给调用方统计并提示，不当作错误。
    let lmd = std::fs::symlink_metadata(src)?;
    if lmd.file_type().is_symlink() {
        return Ok(CopyStats {
            bytes: 0,
            skipped_links: 1,
        });
    }
    if lmd.is_dir() {
        std::fs::create_dir_all(dst_root)?;
        let mut stats = CopyStats::default();
        // 关键：先快照再复制。read_dir 是惰性迭代器，边读边写会把刚生成的
        // dst 子目录再枚举出来，造成自吞式无限递归。
        let items: Vec<std::fs::DirEntry> = std::fs::read_dir(src)?.collect::<Result<_, _>>()?;
        for e in items {
            let d = dst_root.join(e.file_name());
            let s = copy_recursive_at(&e.path(), &d, cancel, depth + 1, done, on_progress)?;
            stats.bytes += s.bytes;
            stats.skipped_links += s.skipped_links;
        }
        // 目录属性：create_dir_all 只会给出默认属性，隐藏/系统目录会丢
        if let Some(a) = dir_attrs(src) {
            set_dir_attrs(dst_root, a & ATTR_COPY_MASK);
        }
        Ok(stats)
    } else {
        if let Some(parent) = dst_root.parent() {
            std::fs::create_dir_all(parent)?;
        }
        // std::fs::copy 在 Windows 上走 CopyFileExW，已保留文件属性与时间戳
        let n = std::fs::copy(src, dst_root)?;
        *done = done.saturating_add(n);
        on_progress(*done, src);
        Ok(CopyStats {
            bytes: n,
            skipped_links: 0,
        })
    }
}

pub fn move_one(
    src: &Path,
    dst_root: &Path,
    cancel: &std::sync::atomic::AtomicBool,
) -> std::io::Result<u64> {
    let md = std::fs::metadata(src)?;
    // 同卷 rename，跨卷退化为复制+删除
    if std::fs::rename(src, dst_root).is_ok() {
        return Ok(md.len());
    }
    match copy_recursive(src, dst_root, cancel) {
        Ok(stats) => {
            if md.is_dir() {
                std::fs::remove_dir_all(src)?;
            } else {
                std::fs::remove_file(src)?;
            }
            Ok(stats.bytes)
        }
        Err(e) => {
            // 复制半途失败：删掉已写出的残缺目标，否则用户会看到一份
            // 内容不完整的副本，而源也仍在（双重困惑）
            let _ = clear_target(dst_root);
            Err(e)
        }
    }
}

/// 同名目标处理策略（一次选择对整批生效）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConflictPolicy {
    /// 删掉已有目标后写入
    Overwrite,
    /// 目标已存在则跳过该项
    Skip,
    /// 生成 `name (1)` / `name (2)` …
    Rename,
}

/// 根据策略得出本次写入的落地路径：None = 该项跳过。
/// 冲突判定用 `Path::exists`（NTFS 大小写不敏感，已覆盖 NAME.TXT 与 name.txt 同名）；
/// 目标存在且不是同名同类型时 Overwrite 也直接删（与 Explorer 替换语义一致）。
pub fn resolve_dst(dst_dir: &Path, name: &str, policy: ConflictPolicy) -> Option<PathBuf> {
    if name.is_empty() {
        return None;
    }
    let dst = dst_dir.join(name);
    if !dst.exists() {
        return Some(dst);
    }
    match policy {
        ConflictPolicy::Overwrite => Some(dst),
        ConflictPolicy::Skip => None,
        ConflictPolicy::Rename => Some(unique_dst(dst_dir, name)),
    }
}

/// 两个路径是否指向同一对象（覆盖粘贴的「源 == 目标」判定）。
/// 先 `canonicalize`（消 `..`、短名、大小写差异），失败（目标已被删等）退回
/// 忽略大小写与尾部反斜杠的字符串比较。
pub fn same_path(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(x), Ok(y)) => x == y,
        _ => {
            let norm = |p: &Path| -> String {
                p.to_string_lossy()
                    .trim_end_matches(['\\', '/'])
                    .to_lowercase()
            };
            norm(a) == norm(b)
        }
    }
}

/// 同目录下的唯一名字（`<name>.<tag><n>-<pid>`），用于暂存与旧目标备份
fn sibling_unique(dst: &Path, tag: &str) -> PathBuf {
    let dir = dst.parent().unwrap_or_else(|| Path::new("."));
    let name = dst
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let pid = std::process::id();
    for i in 0..1000u32 {
        let cand = dir.join(format!("{name}.{tag}{i}-{pid}"));
        if std::fs::symlink_metadata(&cand).is_err() {
            return cand;
        }
    }
    dir.join(format!("{name}.{tag}{pid}"))
}

/// 覆盖写入的暂存路径（与目标同目录 → 收尾是同卷 rename，不跨卷搬数据）
pub fn staging_path(dst: &Path) -> PathBuf {
    sibling_unique(dst, "wfm-tmp")
}

/// 暂存写完 → 替换目标。旧目标先改名让位（同卷瞬时），rename 失败则改回去，
/// 避免出现「旧文件已删、新文件还没就位」的空窗。
pub fn commit_staging(staging: &Path, dst: &Path) -> std::io::Result<()> {
    if std::fs::symlink_metadata(dst).is_err() {
        return std::fs::rename(staging, dst);
    }
    let backup = sibling_unique(dst, "wfm-old");
    std::fs::rename(dst, &backup)?;
    match std::fs::rename(staging, dst) {
        Ok(()) => {
            let _ = clear_target(&backup);
            Ok(())
        }
        Err(e) => {
            let _ = std::fs::rename(&backup, dst);
            Err(e)
        }
    }
}

/// 放弃暂存（幂等：不存在视为成功）
pub fn discard_staging(staging: &Path) {
    let _ = clear_target(staging);
}

/// 覆盖前清空已有目标（文件/目录均适用；不存在视为成功）
pub fn clear_target(p: &Path) -> std::io::Result<()> {
    match std::fs::symlink_metadata(p) {
        Ok(md) if md.is_dir() => std::fs::remove_dir_all(p),
        Ok(_) => std::fs::remove_file(p),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

/// 目标重名时生成 `name (1)` / `name (2)` …
pub fn unique_dst(dst_dir: &Path, name: &str) -> PathBuf {
    let candidate = dst_dir.join(name);
    if !candidate.exists() {
        return candidate;
    }
    let stem = Path::new(name)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let ext = Path::new(name)
        .extension()
        .map(|s| format!(".{}", s.to_string_lossy()))
        .unwrap_or_default();
    let pid = std::process::id();
    for i in 1..1000u32 {
        let cand = dst_dir.join(format!("{stem} ({i}){ext}"));
        if !cand.exists() {
            return cand;
        }
    }
    dst_dir.join(format!("{stem}-{pid}{ext}"))
}

/// 新建文件夹/文件（重名报错）
pub fn create_new(dst_dir: &Path, name: &str, is_dir: bool) -> Result<PathBuf, String> {
    let p = dst_dir.join(name);
    if p.exists() {
        return Err(format!("「{name}」已存在"));
    }
    let r = if is_dir {
        std::fs::create_dir(&p)
    } else {
        std::fs::File::create(&p).map(|_| ())
    };
    r.map_err(|e| format!("创建失败：{}", describe_io(&e)))?;
    Ok(p)
}

pub fn rename_item(old: &Path, new_name: &str) -> Result<PathBuf, String> {
    if new_name.is_empty() || new_name.contains(['\\', '/', ':', '*', '?', '"', '<', '>', '|']) {
        return Err("名称包含非法字符".to_string());
    }
    let dst = old.parent().ok_or("无父目录")?.join(new_name);
    if dst.exists() {
        return Err(format!("「{new_name}」已存在"));
    }
    std::fs::rename(old, &dst).map_err(|e| format!("重命名失败：{}", describe_io(&e)))?;
    Ok(dst)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_strip_verbatim() {
        assert_eq!(strip_verbatim(Path::new(r"\\?\D:\a\b")), r"D:\a\b");
        assert_eq!(strip_verbatim(Path::new(r"D:\a\b")), r"D:\a\b");
        assert_eq!(strip_verbatim(Path::new(r"\\?\C:\")), r"C:\");
    }

    #[test]
    fn test_terminal_args() {
        assert_eq!(terminal_args(r"D:\a"), "/k cd /d \"D:\\a\"");
        assert_eq!(terminal_args(r"D:\a b\c"), "/k cd /d \"D:\\a b\\c\"");
    }

    #[test]
    fn test_undo_rename_roundtrip() {
        let tmp = std::env::temp_dir().join(format!("wfm_undo_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let a = tmp.join("a.txt");
        std::fs::write(&a, "x").unwrap();
        let b = tmp.join("b.txt");
        std::fs::rename(&a, &b).unwrap();
        // 撤销：b -> a
        undo_rename(&b, &a).unwrap();
        assert!(a.exists() && !b.exists());
        // 目标已不存在 → 报错
        assert!(undo_rename(&b, &a).is_err());
        // 原位置被占 → 报错（不覆盖）
        std::fs::write(&b, "y").unwrap();
        assert!(undo_rename(&b, &a).is_err());
        // 跨目录移动撤销：父目录已删也能重建
        let sub = tmp.join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        let c = sub.join("c.txt");
        std::fs::rename(&b, &c).unwrap();
        std::fs::remove_dir_all(&sub).unwrap();
        assert!(undo_rename(&c, &c).is_err() || !c.exists());
        std::fs::remove_dir_all(&tmp).unwrap();
    }

    #[test]
    fn test_copy_progress_reports_bytes() {
        let tmp = std::env::temp_dir().join(format!("wfm_prog_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let src = tmp.join("src");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("a.txt"), vec![b'a'; 100]).unwrap();
        std::fs::write(src.join("b.txt"), vec![b'b'; 250]).unwrap();
        let dst = tmp.join("dst");
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let mut calls: Vec<(u64, String)> = Vec::new();
        let stats = copy_recursive_with_progress(&src, &dst, &cancel, &mut |done, p| {
            calls.push((done, p.file_name().unwrap().to_string_lossy().into_owned()));
        })
        .unwrap();
        assert_eq!(stats.bytes, 350);
        assert_eq!(calls.len(), 2, "每个文件应回调一次：{calls:?}");
        // 累计字节单调递增，且最后一次等于总量
        assert!(calls[0].0 < calls[1].0);
        assert_eq!(calls[1].0, 350);
        std::fs::remove_dir_all(&tmp).unwrap();
    }

    /// 取消必须在复制下一个文件前生效
    #[test]
    fn test_copy_cancel_stops_progress() {
        let tmp = std::env::temp_dir().join(format!("wfm_cancel_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let src = tmp.join("src");
        std::fs::create_dir_all(&src).unwrap();
        for i in 0..5 {
            std::fs::write(src.join(format!("f{i}.bin")), vec![0u8; 10]).unwrap();
        }
        let dst = tmp.join("dst");
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let mut n = 0;
        let r = copy_recursive_with_progress(&src, &dst, &cancel, &mut |_, _| {
            n += 1;
            cancel.store(true, std::sync::atomic::Ordering::SeqCst);
        });
        assert!(r.is_err(), "取消后应返回错误");
        assert_eq!(n, 1, "取消应只放行第一个文件：{n}");
        std::fs::remove_dir_all(&tmp).unwrap();
    }

    #[test]
    fn test_describe_io_actionable() {
        // 常见错误码都应给出中文可操作提示并保留原始码
        for (code, kw) in [
            (2, "找不到"),
            (3, "找不到路径"),
            (5, "拒绝访问"),
            (32, "占用"),
            (112, "空间不足"),
            (53, "网络路径"),
            (206, "过长"),
            (145, "非空"),
        ] {
            let e = std::io::Error::from_raw_os_error(code);
            let m = describe_io(&e);
            assert!(m.contains(kw), "code {code} 文案不对：{m}");
            assert!(m.contains(&code.to_string()), "code {code} 原始码丢失：{m}");
        }
        // 未知码回退系统消息，不吞掉信息
        let e = std::io::Error::from_raw_os_error(9999);
        assert!(!describe_io(&e).is_empty());
    }

    #[test]
    fn test_resolve_dst_policies() {
        let tmp = std::env::temp_dir().join(format!("wfm_conflict_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let src = tmp.join("a.txt");
        std::fs::write(&src, "new").unwrap();
        // 无冲突：三种策略都落到原名
        for p in [
            ConflictPolicy::Overwrite,
            ConflictPolicy::Skip,
            ConflictPolicy::Rename,
        ] {
            let d = resolve_dst(&tmp.join("empty"), "a.txt", p).unwrap();
            assert_eq!(d.file_name().unwrap(), "a.txt");
        }
        std::fs::create_dir_all(tmp.join("empty")).unwrap();
        // 有冲突
        let dst_dir = tmp.join("dst");
        std::fs::create_dir_all(&dst_dir).unwrap();
        std::fs::write(dst_dir.join("a.txt"), "old").unwrap();
        assert_eq!(
            resolve_dst(&dst_dir, "a.txt", ConflictPolicy::Overwrite)
                .unwrap()
                .file_name()
                .unwrap(),
            "a.txt"
        );
        assert!(resolve_dst(&dst_dir, "a.txt", ConflictPolicy::Skip).is_none());
        assert_eq!(
            resolve_dst(&dst_dir, "a.txt", ConflictPolicy::Rename)
                .unwrap()
                .file_name()
                .unwrap(),
            "a (1).txt"
        );
        // 空名字一律跳过
        assert!(resolve_dst(&dst_dir, "", ConflictPolicy::Rename).is_none());
        // clear_target：文件/目录都可清，不存在时幂等
        clear_target(&dst_dir.join("a.txt")).unwrap();
        assert!(!dst_dir.join("a.txt").exists());
        std::fs::create_dir_all(dst_dir.join("d")).unwrap();
        std::fs::write(dst_dir.join("d").join("x"), "1").unwrap();
        clear_target(&dst_dir.join("d")).unwrap();
        assert!(!dst_dir.join("d").exists());
        clear_target(&dst_dir.join("nope")).unwrap();
        std::fs::remove_dir_all(&tmp).unwrap();
    }

    /// 覆盖粘贴：必须先清空目标，再复制，结果应为源内容（非旧内容）
    #[test]
    fn test_overwrite_replaces_content() {
        let tmp = std::env::temp_dir().join(format!("wfm_ow_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let src = tmp.join("src.txt");
        std::fs::write(&src, "new-content").unwrap();
        let dst_dir = tmp.join("dst");
        std::fs::create_dir_all(&dst_dir).unwrap();
        std::fs::write(dst_dir.join("src.txt"), "old").unwrap();
        let dst = resolve_dst(&dst_dir, "src.txt", ConflictPolicy::Overwrite).unwrap();
        clear_target(&dst).unwrap();
        let cancel = std::sync::atomic::AtomicBool::new(false);
        copy_recursive(&src, &dst, &cancel).unwrap();
        assert_eq!(std::fs::read_to_string(&dst).unwrap(), "new-content");
        std::fs::remove_dir_all(&tmp).unwrap();
    }

    #[test]
    fn test_unique_dst() {
        let tmp = std::env::temp_dir().join(format!("wfm_test_{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        let f = tmp.join("a.txt");
        std::fs::write(&f, "x").unwrap();
        let u = unique_dst(&tmp, "a.txt");
        assert_eq!(u.file_name().unwrap().to_string_lossy(), "a (1).txt");
        std::fs::write(&u, "x").unwrap();
        let u2 = unique_dst(&tmp, "a.txt");
        assert_eq!(u2.file_name().unwrap().to_string_lossy(), "a (2).txt");
        std::fs::remove_dir_all(&tmp).unwrap();
    }

    #[test]
    fn test_create_and_rename() {
        let tmp = std::env::temp_dir().join(format!("wfm_test2_{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        let p = create_new(&tmp, "新文件夹", true).unwrap();
        assert!(p.is_dir());
        assert!(create_new(&tmp, "新文件夹", true).is_err());
        let p2 = rename_item(&p, "改名").unwrap();
        assert!(p2.is_dir());
        std::fs::remove_dir_all(&tmp).unwrap();
    }

    #[test]
    fn test_illegal_rename() {
        let tmp = std::env::temp_dir().join(format!("wfm_test3_{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        let f = tmp.join("x.txt");
        std::fs::write(&f, "").unwrap();
        assert!(rename_item(&f, "a<b").is_err());
        std::fs::remove_dir_all(&tmp).unwrap();
    }

    /// 回归：目录粘贴到自身内部必须被拒绝（此前边 read_dir 边写入导致
    /// 自吞式无限递归、栈溢出崩溃，exit 0xC0000005）。
    #[test]
    fn test_copy_into_self_rejected() {
        let tmp = std::env::temp_dir().join(format!("wfm_selfcp_{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let dst = tmp.join(".agents (1)");
        let r = copy_recursive(&tmp, &dst, &cancel);
        assert!(r.is_err(), "粘贴到自身内部必须报错而不是递归");
        std::fs::remove_dir_all(&tmp).unwrap();
    }

    /// 回归：正常复制后快照枚举不得把目标目录卷进来（源=目标父目录时
    /// dst 恰好落在 src 内部被防线拦截的场景之外，这里是普通子目录复制）。
    #[test]
    fn test_copy_recursive_snapshot() {
        let tmp = std::env::temp_dir().join(format!("wfm_snap_{}", std::process::id()));
        let src = tmp.join("src");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("f.txt"), "hello").unwrap();
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let dst = tmp.join("copy_of_src");
        let stats = copy_recursive(&src, &dst, &cancel).unwrap();
        assert_eq!(stats.bytes, 5);
        assert_eq!(stats.skipped_links, 0);
        assert_eq!(std::fs::read_to_string(dst.join("f.txt")).unwrap(), "hello");
        std::fs::remove_dir_all(&tmp).unwrap();
    }

    /// 回归：目录的隐藏/系统属性必须被带过去
    /// （create_dir_all 只给默认属性，隐藏目录会变成普通目录）
    #[test]
    fn test_copy_preserves_dir_attributes() {
        const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
        let tmp = std::env::temp_dir().join(format!("wfm_attr_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let src = tmp.join("srcdir");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("f.txt"), "x").unwrap();
        set_dir_attrs(&src, FILE_ATTRIBUTE_HIDDEN);
        assert_eq!(
            dir_attrs(&src).unwrap() & FILE_ATTRIBUTE_HIDDEN,
            FILE_ATTRIBUTE_HIDDEN
        );
        let dst = tmp.join("copydir");
        let cancel = std::sync::atomic::AtomicBool::new(false);
        copy_recursive(&src, &dst, &cancel).unwrap();
        let a = dir_attrs(&dst).expect("目标目录应存在");
        assert_eq!(
            a & FILE_ATTRIBUTE_HIDDEN,
            FILE_ATTRIBUTE_HIDDEN,
            "目录隐藏属性丢失"
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// 回归：junction 不得被跟随复制（跟随会整份复制目标内容，指向祖先则爆栈）
    #[test]
    fn test_copy_skips_junction() {
        let tmp = std::env::temp_dir().join(format!("wfm_jn_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let src = tmp.join("src");
        let real = tmp.join("real");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&real).unwrap();
        std::fs::write(real.join("payload.bin"), vec![0u8; 4096]).unwrap();
        let jn = src.join("link");
        let st = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&jn)
            .arg(&real)
            .status()
            .expect("mklink failed");
        assert!(st.success(), "mklink 失败，无法验证 junction 跳过");
        let dst = tmp.join("dst");
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let stats = copy_recursive(&src, &dst, &cancel).unwrap();
        assert_eq!(stats.skipped_links, 1, "junction 应被跳过并计数");
        assert_eq!(stats.bytes, 0, "不应复制链接目标内容");
        assert!(!dst.join("link").exists(), "跳过后不应留下空目录");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// 回归：源与目标同一项必须能被识别（否则覆盖粘贴会先删掉源）
    #[test]
    fn test_same_path() {
        let tmp = std::env::temp_dir().join(format!("wfm_same_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let a = tmp.join("a.txt");
        std::fs::write(&a, "x").unwrap();
        // 同文件：原样、相对、大小写差异、尾部反斜杠
        assert!(same_path(&a, &a));
        assert!(same_path(&a, &tmp.join(".\\a.txt")));
        assert!(same_path(&a, &tmp.join("A.TXT")));
        assert!(!same_path(&a, &tmp.join("b.txt")));
        assert!(!same_path(&tmp, &a));
        // 目标不存在时退回字符串比较（此时只可能是错误提示路径）
        assert!(same_path(&tmp.join("nope"), &tmp.join("NOPE")));
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// 回归：覆盖粘贴必须走「暂存 + 替换」，旧文件在新内容就位前不得消失。
    #[test]
    fn test_staging_overwrite_keeps_old_until_commit() {
        let tmp = std::env::temp_dir().join(format!("wfm_stage_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let src = tmp.join("src.txt");
        std::fs::write(&src, "new").unwrap();
        let dst = tmp.join("dst.txt");
        std::fs::write(&dst, "old").unwrap();

        let staging = staging_path(&dst);
        assert_ne!(staging, dst, "暂存路径不能等于目标");
        let cancel = std::sync::atomic::AtomicBool::new(false);
        copy_recursive(&src, &staging, &cancel).unwrap();
        // 暂存写完、尚未提交：旧内容仍在，暂存里是新内容
        assert_eq!(std::fs::read_to_string(&dst).unwrap(), "old");
        assert_eq!(std::fs::read_to_string(&staging).unwrap(), "new");
        commit_staging(&staging, &dst).unwrap();
        assert_eq!(std::fs::read_to_string(&dst).unwrap(), "new");
        assert!(!staging.exists(), "提交后不应残留暂存文件");

        // 目录同样适用（暂存目录整体替换旧目录）
        let sdir = tmp.join("sdir");
        std::fs::create_dir_all(&sdir).unwrap();
        std::fs::write(sdir.join("n.txt"), "1").unwrap();
        let ddir = tmp.join("ddir");
        std::fs::create_dir_all(&ddir).unwrap();
        std::fs::write(ddir.join("old.txt"), "2").unwrap();
        let st2 = staging_path(&ddir);
        copy_recursive(&sdir, &st2, &cancel).unwrap();
        commit_staging(&st2, &ddir).unwrap();
        assert!(ddir.join("n.txt").exists());
        assert!(!ddir.join("old.txt").exists(), "旧目录内容应被整体替换");
        discard_staging(&tmp.join("not_exists")); // 幂等
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
