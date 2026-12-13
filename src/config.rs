//! 设置持久化：%LOCALAPPDATA%\windFileManger\config.toml

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// 远程密码的落盘编码：DPAPI（当前用户）加密后转 hex，前缀 `dpapi:` 标识。
/// 旧配置里是明文，加载时原样保留，下次保存自动转成密文。
const DPAPI_PREFIX: &str = "dpapi:";

fn to_hex(b: &[u8]) -> String {
    let mut s = String::with_capacity(b.len() * 2);
    for x in b {
        s.push_str(&format!("{x:02x}"));
    }
    s
}

fn from_hex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(s.len() / 2);
    for i in (0..b.len()).step_by(2) {
        let hi = (b[i] as char).to_digit(16)?;
        let lo = (b[i + 1] as char).to_digit(16)?;
        out.push(((hi << 4) | lo) as u8);
    }
    Some(out)
}

/// DPAPI 加密（绑当前用户，拷到别机/别的用户解不开）
#[cfg(windows)]
fn dpapi_protect(plain: &str) -> Option<Vec<u8>> {
    use windows_sys::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData,
    };
    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: plain.len() as u32,
        pbData: plain.as_bytes().as_ptr() as *mut u8,
    };
    let mut out_blob = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: std::ptr::null_mut(),
    };
    let ok = unsafe {
        CryptProtectData(
            &in_blob,
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
    };
    if ok == 0 || out_blob.pbData.is_null() {
        return None;
    }
    let v =
        unsafe { std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize).to_vec() };
    unsafe { windows_sys::Win32::Foundation::LocalFree(out_blob.pbData as *mut core::ffi::c_void) };
    Some(v)
}

#[cfg(windows)]
fn dpapi_unprotect(blob: &[u8]) -> Option<String> {
    use windows_sys::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptUnprotectData,
    };
    let in_blob = CRYPT_INTEGER_BLOB {
        cbData: blob.len() as u32,
        pbData: blob.as_ptr() as *mut u8,
    };
    let mut out_blob = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: std::ptr::null_mut(),
    };
    let ok = unsafe {
        CryptUnprotectData(
            &in_blob,
            std::ptr::null_mut(),
            std::ptr::null(),
            std::ptr::null(),
            std::ptr::null(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut out_blob,
        )
    };
    if ok == 0 || out_blob.pbData.is_null() {
        return None;
    }
    let v =
        unsafe { std::slice::from_raw_parts(out_blob.pbData, out_blob.cbData as usize).to_vec() };
    unsafe { windows_sys::Win32::Foundation::LocalFree(out_blob.pbData as *mut core::ffi::c_void) };
    String::from_utf8(v).ok()
}

/// 落盘前：明文密码 -> `dpapi:<hex>`
fn encode_pass(p: &str) -> String {
    if p.is_empty() || p.starts_with(DPAPI_PREFIX) {
        return p.to_string();
    }
    #[cfg(windows)]
    if let Some(enc) = dpapi_protect(p) {
        return format!("{DPAPI_PREFIX}{}", to_hex(&enc));
    }
    // 加密失败（极少见）：宁可不存也不退化为明文
    String::new()
}

/// 加载后：`dpapi:<hex>` -> 明文；无前缀视为旧版明文配置
fn decode_pass(p: &str) -> String {
    let Some(hex) = p.strip_prefix(DPAPI_PREFIX) else {
        return p.to_string();
    };
    #[cfg(windows)]
    if let Some(blob) = from_hex(hex)
        && let Some(plain) = dpapi_unprotect(&blob)
    {
        return plain;
    }
    // 解不开（换了机器/用户）：留空，让用户重新输入，不报错刷屏
    String::new()
}

/// 当前配置 schema 版本。结构变更时递增，并在 load_from 里按需迁移。
pub const CONFIG_SCHEMA_VERSION: u32 = 1;

/// 远程访问条目：kind = smb / ftp / webdav / dlna
#[derive(Serialize, Deserialize, Clone, Default)]
#[serde(default)]
pub struct RemoteItem {
    pub kind: String,
    pub name: String,
    pub url: String,
    /// 登录账号（空 = 匿名/Windows 当前用户）
    pub user: String,
    /// 登录密码（仅保存在本机配置文件）
    pub pass: String,
}

#[derive(Serialize, Deserialize, Clone)]
#[serde(default)]
pub struct Config {
    /// 配置 schema 版本：后续字段迁移的依据（旧文件无此字段时取默认值）
    pub schema_version: u32,
    pub window_w: f32,
    pub window_h: f32,
    /// 退出时是否最大化（还原尺寸另存，不取最大化尺寸）
    pub window_max: bool,
    pub grid_view: bool,
    pub sort_by: i32,
    pub sort_asc: bool,
    pub show_hidden: bool,
    pub favorites: Vec<String>,
    /// 每个标签的当前目录（按标签顺序，退出时保存）
    pub last_tabs: Vec<String>,
    /// 激活标签在 last_tabs 中的下标
    pub active_tab: usize,
    /// 远程访问条目（侧栏「远程访问」段）
    pub remotes: Vec<RemoteItem>,
    /// 秒搜自建索引的根列表（如 ["D:", "E:"]）；空 = 全部固定盘
    pub index_drives: Vec<String>,
    /// 启动时非管理员是否提示提权（true=提示）
    pub admin_prompt: bool,
    /// UI 色调模式：0 浅色 / 1 深色 / 2 跟随系统
    pub theme: i32,
    /// 快捷键表：动作名 → 键名（如 "delete" → "Delete"）
    pub hotkeys: HashMap<String, String>,
    /// 搜索后缀筛选类型（含「全部」；exts 为分号分隔的扩展名，空串=全部）
    pub ext_filters: Vec<ExtFilter>,
}

/// 搜索后缀筛选项（设置页可增删）
#[derive(Serialize, Deserialize, Clone)]
pub struct ExtFilter {
    pub label: String,
    /// 分号分隔的扩展名（如 "jpg;jpeg;png"），空串 = 全部
    pub exts: String,
}

/// 默认快捷键表（动作名 → 默认键）
pub fn default_hotkeys() -> HashMap<String, String> {
    [
        ("delete", "Delete"),
        ("delete-permanent", "Shift+Delete"),
        ("undo", "Ctrl+Z"),
        ("rename", "F2"),
        ("copy", "Ctrl+C"),
        ("cut", "Ctrl+X"),
        ("paste", "Ctrl+V"),
        ("select-all", "Ctrl+A"),
        ("back", "Alt+Left"),
        ("forward", "Alt+Right"),
        ("parent", "Backspace"),
        ("refresh", "F5"),
        ("multi-mode", "Ctrl+M"),
        ("focus-search", "Ctrl+F"),
        ("edit-path", "Ctrl+L"),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v.to_string()))
    .collect()
}

/// 动作名 → 设置页显示名（顺序即设置页展示顺序）
pub const HOTKEY_ACTIONS: &[(&str, &str)] = &[
    ("delete", "删除到回收站"),
    ("delete-permanent", "永久删除"),
    ("undo", "撤销（改名/移动）"),
    ("rename", "重命名"),
    ("copy", "复制"),
    ("cut", "剪切"),
    ("paste", "粘贴"),
    ("select-all", "全选"),
    ("multi-mode", "多选模式"),
    ("back", "后退"),
    ("forward", "前进"),
    ("parent", "上级目录"),
    ("refresh", "刷新"),
    ("focus-search", "聚焦搜索框"),
    ("edit-path", "编辑路径"),
];

/// 默认后缀筛选类型（与 ExtFilter 顺序对应工具栏下拉序号）
pub fn default_ext_filters() -> Vec<ExtFilter> {
    vec![
        ExtFilter {
            label: "全部".into(),
            exts: String::new(),
        },
        ExtFilter {
            label: "txt".into(),
            exts: "txt".into(),
        },
        ExtFilter {
            label: "md".into(),
            exts: "md".into(),
        },
        ExtFilter {
            label: "pdf".into(),
            exts: "pdf".into(),
        },
        ExtFilter {
            label: "图片".into(),
            exts: "jpg;jpeg;png;gif;webp;bmp;svg".into(),
        },
        ExtFilter {
            label: "视频".into(),
            exts: "mp4;mkv;avi;mov;flv;wmv;webm".into(),
        },
    ]
}

impl Default for Config {
    fn default() -> Self {
        Self {
            schema_version: CONFIG_SCHEMA_VERSION,
            window_w: 1180.0,
            window_h: 760.0,
            window_max: false,
            grid_view: false,
            sort_by: 0,
            sort_asc: true,
            show_hidden: false,
            favorites: Vec::new(),
            last_tabs: Vec::new(),
            active_tab: 0,
            remotes: Vec::new(),
            index_drives: Vec::new(),
            admin_prompt: true,
            theme: 0,
            hotkeys: default_hotkeys(),
            ext_filters: default_ext_filters(),
        }
    }
}

impl Config {
    /// 会话恢复的标签目录列表（剔除失效项），空则返回 None。
    /// 远程路径（SMB/FTP/WebDAV/DLNA）无法用 is_dir 校验，按前缀放行。
    pub fn restored_tabs(&self) -> Option<(Vec<String>, usize)> {
        let dirs: Vec<String> = self
            .last_tabs
            .iter()
            .filter(|p| Path::new(p.as_str()).is_dir() || is_remote_path(p))
            .cloned()
            .collect();
        if dirs.is_empty() {
            return None;
        }
        let active = self.active_tab.min(dirs.len() - 1);
        Some((dirs, active))
    }
}

/// 远程路径前缀判断（与 remote::is_remote 语义一致，此处独立实现避免模块耦合）
pub fn is_remote_path(p: &str) -> bool {
    p.starts_with("\\\\")
        || ["ftp://", "http://", "https://", "dlna://"]
            .iter()
            .any(|s| p.starts_with(s))
}

impl RemoteItem {
    /// 从地址推断 (kind, 默认名称)。支持：
    /// `\\host\share`（SMB）、`ftp(s)://…`、`http(s)://…`（WebDAV）、`dlna://…`
    pub fn infer(url: &str) -> Option<(String, String)> {
        let u = url.trim();
        if u.starts_with("\\\\") {
            let name = u
                .trim_start_matches('\\')
                .split(['\\', '/'])
                .nth(1)
                .filter(|s| !s.is_empty())
                .unwrap_or("SMB 共享");
            return Some(("smb".into(), name.to_string()));
        }
        let (scheme, rest) = u.split_once("://")?;
        if rest.is_empty() {
            return None;
        }
        match scheme {
            "ftp" | "ftps" => Some(("ftp".into(), host_of(rest))),
            "http" | "https" => Some(("webdav".into(), host_of(rest))),
            "dlna" => Some(("dlna".into(), host_of(rest))),
            _ => None,
        }
    }
}

/// host[:port][/path] → host[:port]
fn host_of(rest: &str) -> String {
    let hostport = rest.split(['/', '?']).next().unwrap_or(rest);
    if hostport.is_empty() {
        "远程".into()
    } else {
        hostport.to_string()
    }
}

pub fn config_dir() -> PathBuf {
    let base = std::env::var("LOCALAPPDATA")
        .unwrap_or_else(|_| std::env::temp_dir().to_string_lossy().into_owned());
    PathBuf::from(base).join("windFileManger")
}

/// 快捷键表修补（加载时执行）：
/// ① 去掉历史版本误写进配置的捕获前缀 `__cap:`（它让新键位永远匹配不上）；
/// ② 空白值视为未绑定，从表里摘掉；
/// ③ 缺失的动作补回默认键位——旧配置里没有新增动作（如 `undo`/`edit-path`）时，
///    这些动作会永远没有键可用（Ctrl+Z / Ctrl+L 完全失灵）。
pub fn normalize_hotkeys(map: &mut HashMap<String, String>) {
    for v in map.values_mut() {
        if let Some(rest) = v.strip_prefix("__cap:") {
            *v = rest.to_string();
        }
        let trimmed = v.trim();
        if trimmed.len() != v.len() {
            *v = trimmed.to_string();
        }
    }
    map.retain(|_, v| !v.is_empty());
    for (action, key) in default_hotkeys() {
        map.entry(action).or_insert(key);
    }
}

pub fn config_path() -> PathBuf {
    config_dir().join("config.toml")
}

pub fn load() -> Config {
    load_from(&config_path())
}

/// 从指定路径加载（测试用路径注入，不碰用户真实配置）。
/// 解析失败时把坏文件改名为 `*.bad` 留存现场，再回落默认值：
/// 旧行为是静默丢全部设置（窗口尺寸/标签会话/收藏夹/快捷键/远程条目）。
pub fn load_from(path: &Path) -> Config {
    let s = match std::fs::read_to_string(path) {
        Ok(s) => s,
        Err(_) => return Config::default(),
    };
    match toml::from_str::<Config>(&s) {
        Ok(mut c) => {
            // 远程密码在内存中以明文存在，落盘时再加密
            for r in c.remotes.iter_mut() {
                r.pass = decode_pass(&r.pass);
            }
            normalize_hotkeys(&mut c.hotkeys);
            c
        }
        Err(e) => {
            let bad = path.with_extension("toml.bad");
            let _ = std::fs::rename(path, &bad);
            crate::flog!("[config] 配置解析失败，已保留为 {}：{e}", bad.display());
            Config::default()
        }
    }
}

pub fn save(cfg: &Config) {
    save_to(cfg, &config_path());
}

/// 原子写入：先写 `*.tmp` 再 rename 替换。
/// 直接覆写会在崩溃/掉电时留下半截 toml，下次启动回落到全默认。
pub fn save_to(cfg: &Config, path: &Path) {
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    // 密码字段落盘前转成 DPAPI 密文（其余字段原样）
    let mut encrypted_copy = cfg.clone();
    for r in encrypted_copy.remotes.iter_mut() {
        r.pass = encode_pass(&r.pass);
    }
    let Ok(s) = toml::to_string_pretty(&encrypted_copy) else {
        return;
    };
    let tmp = path.with_extension("toml.tmp");
    if std::fs::write(&tmp, &s).is_err() {
        let _ = std::fs::remove_file(&tmp);
        return;
    }
    // Windows 上 rename 带 MOVEFILE_REPLACE_EXISTING，可覆盖已存在的目标
    if std::fs::rename(&tmp, path).is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_atomic_save_and_reload() {
        let dir = std::env::temp_dir().join(format!("wfm_cfg_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("config.toml");
        let mut cfg = Config {
            favorites: vec!["C:\\one".into()],
            ..Default::default()
        };
        save_to(&cfg, &p);
        assert!(p.exists(), "首次写入应生成配置文件");
        assert!(
            !dir.join("config.toml.tmp").exists(),
            "临时文件必须被 rename 掉"
        );
        // 二次保存覆盖旧内容
        cfg.favorites = vec!["C:\\two".into()];
        save_to(&cfg, &p);
        assert_eq!(load_from(&p).favorites, vec!["C:\\two"]);
        assert_eq!(load_from(&p).schema_version, CONFIG_SCHEMA_VERSION);
        assert!(!dir.join("config.toml.tmp").exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// 损坏配置：不静默丢弃，改名 .bad 保留现场并回落默认值
    #[test]
    fn test_corrupt_config_preserved() {
        let dir = std::env::temp_dir().join(format!("wfm_cfgbad_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("config.toml");
        std::fs::write(&p, "window_w = 1000.0\nthis is not toml [[[").unwrap();
        let cfg = load_from(&p);
        assert_eq!(cfg.window_w, Config::default().window_w, "应回落默认值");
        assert!(!p.exists(), "坏文件应被移走");
        assert!(dir.join("config.toml.bad").exists(), "坏文件必须保留现场");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// 模拟掉电：只剩半截文件时不得 panic，也不能把旧值错误解析成新值
    #[test]
    fn test_truncated_config_falls_back() {
        let dir = std::env::temp_dir().join(format!("wfm_cfgtr_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("config.toml");
        std::fs::write(&p, "window_w = 1200.0\n[hotk").unwrap();
        let cfg = load_from(&p);
        assert!(cfg.hotkeys.contains_key("delete"), "半截配置应回落默认");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn test_roundtrip() {
        let cfg = Config {
            grid_view: true,
            sort_by: 3,
            sort_asc: false,
            favorites: vec!["D:\\a".into()],
            window_max: true,
            last_tabs: vec!["D:\\x".into(), "D:\\y".into()],
            active_tab: 1,
            admin_prompt: false,
            theme: 1,
            hotkeys: [("delete".to_string(), "F9".to_string())]
                .into_iter()
                .collect(),
            ext_filters: vec![ExtFilter {
                label: "源码".into(),
                exts: "rs;toml".into(),
            }],
            ..Default::default()
        };
        let s = toml::to_string_pretty(&cfg).unwrap();
        let back: Config = toml::from_str(&s).unwrap();
        assert_eq!(back.sort_by, 3);
        assert!(!back.sort_asc);
        assert!(back.grid_view);
        assert_eq!(back.favorites, vec!["D:\\a"]);
        assert!(back.window_max);
        assert_eq!(back.last_tabs, vec!["D:\\x", "D:\\y"]);
        assert_eq!(back.active_tab, 1);
        // 新字段往返
        assert!(!back.admin_prompt);
        assert_eq!(back.theme, 1);
        assert_eq!(back.hotkeys.get("delete").map(String::as_str), Some("F9"));
        assert_eq!(back.ext_filters.len(), 1);
        assert_eq!(back.ext_filters[0].label, "源码");
        assert_eq!(back.ext_filters[0].exts, "rs;toml");
    }

    #[test]
    fn test_ext_filter_all() {
        // 「全部」项 exts 为空：搜索侧不加 ext 子句（Query::require_ext 不入词）
        let f = ExtFilter {
            label: "全部".into(),
            exts: String::new(),
        };
        assert!(f.exts.is_empty());
    }

    #[test]
    fn test_defaults() {
        let cfg = Config::default();
        // 默认快捷键齐全且与动作表对齐
        for (name, _) in HOTKEY_ACTIONS {
            assert!(cfg.hotkeys.contains_key(*name), "默认快捷键缺少动作 {name}");
        }
        // 默认后缀筛选 = 六项且首项为「全部」
        assert_eq!(cfg.ext_filters.len(), 6);
        assert_eq!(cfg.ext_filters[0].label, "全部");
        // 旧配置文件（无新字段）能以默认值补齐
        let old: Config = toml::from_str("window_w = 1000.0\n").unwrap();
        assert!(old.admin_prompt);
        assert_eq!(old.theme, 0);
        assert_eq!(old.ext_filters.len(), 6);
        assert!(old.hotkeys.contains_key("delete"));
    }

    #[test]
    fn test_restore_tabs() {
        // 失效项被剔除、越界 active 回落
        let cfg = Config {
            last_tabs: vec!["C:\\nonexistent_dir_xyz".into(), "C:\\".into()],
            active_tab: 9,
            ..Default::default()
        };
        let (dirs, active) = cfg.restored_tabs().unwrap();
        assert_eq!(dirs, vec!["C:\\"]);
        assert_eq!(active, 0);
        // 全部失效 → None
        let cfg2 = Config {
            last_tabs: vec!["C:\\nonexistent_dir_xyz".into()],
            ..Default::default()
        };
        assert!(cfg2.restored_tabs().is_none());
        // 空配置 → None
        assert!(Config::default().restored_tabs().is_none());
    }

    #[test]
    fn test_hex_roundtrip() {
        for v in [
            vec![],
            vec![0u8],
            vec![0xDE, 0xAD, 0xBE, 0xEF],
            (0u8..=255).collect(),
        ] {
            let h = to_hex(&v);
            assert_eq!(from_hex(&h).unwrap(), v);
        }
        assert!(from_hex("abc").is_none(), "奇数长度应拒绝");
        assert!(from_hex("zz").is_none(), "非十六进制应拒绝");
    }

    /// 密码落盘不得出现明文：写入后再读回应还原明文
    #[test]
    fn test_remote_pass_encrypted_at_rest() {
        let dir = std::env::temp_dir().join(format!("wfm_dpapi_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("config.toml");
        let secret = "S3cret-Passw0rd";
        let cfg = Config {
            remotes: vec![RemoteItem {
                kind: "smb".into(),
                name: "nas".into(),
                url: "\\\\nas\\media".into(),
                user: "bob".into(),
                pass: secret.into(),
            }],
            ..Default::default()
        };
        save_to(&cfg, &p);
        let raw = std::fs::read_to_string(&p).unwrap();
        assert!(!raw.contains(secret), "配置文件里出现了明文密码：{raw}");
        assert!(raw.contains("dpapi:"), "应标记为 DPAPI 密文");
        // 读回：内存中仍是明文，且能正常使用
        let back = load_from(&p);
        assert_eq!(back.remotes[0].pass, secret);
        assert_eq!(back.remotes[0].user, "bob");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// 旧版配置里的明文密码仍可用（下次保存才转密文）
    #[test]
    fn test_legacy_plaintext_pass_accepted() {
        let dir = std::env::temp_dir().join(format!("wfm_legacy_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("config.toml");
        std::fs::write(
            &p,
            "schema_version = 1\n\n[[remotes]]\nkind = \"smb\"\nname = \"nas\"\nurl = \"\\\\\\\\nas\\\\media\"\nuser = \"bob\"\npass = \"old-plain\"\n",
        )
        .unwrap();
        assert_eq!(load_from(&p).remotes[0].pass, "old-plain");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn test_remote_infer() {
        assert_eq!(
            RemoteItem::infer(r"\\nas\media").unwrap(),
            ("smb".into(), "media".into())
        );
        assert_eq!(
            RemoteItem::infer("ftp://192.168.1.10:2121/").unwrap(),
            ("ftp".into(), "192.168.1.10:2121".into())
        );
        assert_eq!(
            RemoteItem::infer("https://nas.example.com:5005/dav").unwrap(),
            ("webdav".into(), "nas.example.com:5005".into())
        );
        assert_eq!(
            RemoteItem::infer("dlna://192.168.1.5:8200").unwrap(),
            ("dlna".into(), "192.168.1.5:8200".into())
        );
        assert!(RemoteItem::infer("http://").is_none());
        assert!(RemoteItem::infer("gopher://x").is_none());
        assert!(RemoteItem::infer("just text").is_none());
    }
}
