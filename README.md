# windFileManger

一个基于 **Rust + Slint** 的轻量文件管理器，采用**平铺式导航**（侧栏平铺 + 面包屑 + 当前目录平面列表），不使用树形目录。

仅支持 Windows。

## 特性

- **浏览**：多标签页（新标签沿用当前目录）、列表/宫格视图、面包屑导航、前进/后退/上级、显示隐藏文件、类型分类着色、目录大小后台统计。
- **键盘导航**：↑↓ 移动当前行、Home/End/PageUp/PageDown 跳转，Shift+↑↓ 范围选，Enter 打开，空格切换选中；Ctrl+L 输入路径跳转。
- **文件操作**：新建、重命名、删除到回收站、Shift+Delete 永久删除、**Ctrl+Z 撤销改名与移动**、复制/剪切/粘贴（**重名时可选：全部替换/全部跳过/自动改名**）、系统默认打开、属性、打开方式、在资源管理器中显示，与 Explorer 通过剪贴板互通。
- **长任务反馈**：复制/粘贴显示已处理字节与当前文件，可在状态栏取消。
- **快捷键**：Delete / Shift+Delete / Ctrl+Z / F2 / Ctrl+C/X/V/A、Ctrl+L、Alt+Left/Right、Backspace、F5、Ctrl+M、Ctrl+F、Esc，键位可在设置页改绑。
- **搜索**：
  - 当前目录递归搜索；
  - Everything 式全盘秒搜：自建索引（NTFS 卷直读 `$MFT`，需管理员；其他情况回退目录枚举），支持 `AND` / `OR` / `NOT`、通配符与 `ext:` / `size:` / `dm:` / `path:` / `file:` / `folder:` 过滤语法。搜索结果按当前标签页路径**在扫描阶段就限定子树**（不是先取全局前 N 条再过滤），盘根（`C:\` 等）作搜索根时子树同样命中；结果可按名称/大小/类型/修改时间排序。索引落盘在 exe 同级目录，条目数与加载耗取决于卷大小。
- **远程浏览**：SMB / FTP / WebDAV / DLNA 四种协议，路径即 URL，凭证按 host 匹配；SMB 可写，其余三种只读。
- **批量处理**：批量重命名（模板引擎 + 预览）、批量哈希，来自内置的 windSAkinfe。
- **预览**：图片直接显示（超大像素图自动降级为元信息，避免 UI 线程解码占内存），文本前 64 KB 预览（流式读取，不整文件入内存；二进制文件不做文本预览），其他类型显示元信息。
- **配置持久化**：窗口尺寸/最大化状态、标签页与当前路径、视图、排序、收藏夹、快捷键等写入 `%LOCALAPPDATA%\windFileManger\config.toml`（**原子替换写入**，损坏时保留 `config.toml.bad` 并回落默认）。远程访问密码用 **DPAPI**（当前用户作用域）加密后落盘。

项目坚持**独立实现**原则：压缩/哈希/索引/远程协议均自行实现，不调用 Everything 或其他第三方程序。

## 技术栈

- Rust 2024 edition
- Slint 1.18.1（UI）
- serde / toml / chrono
- windows-sys（Win32 API）
- rustls（WebDAV / DLNA 的 HTTPS，ring 后端）
- windsakinfe（仓库内 `windSAkinfe/` 副本，路径依赖）

## 构建与运行

需要 Rust 稳定版工具链和 Windows SDK 环境。

本项目的压缩/哈希能力来自仓库内自带的 `windSAkinfe/` 源码副本，以路径依赖方式引用（`path = "windSAkinfe"`）。clone 后即可构建，不需要再单独取得外部工程：

```
windFileManger/
├── Cargo.toml
├── windSAkinfe/          # 内置源码副本（压缩/哈希/编码算法）
└── ...
```

```powershell
cd windFileManger
cargo build --release
cargo test
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --check
```

运行：

```powershell
.\target\release\windFileManger.exe
# 带初始目录启动
.\target\release\windFileManger.exe D:\code
```

启动时会提示是否以管理员身份重启：管理员权限下才能直读 NTFS `$MFT` 建立完整全盘索引；否则自动降级为目录枚举，搜索范围受限。可在设置页关闭该提示。

### release 体积取舍

当前 release 产物约 **13 MB**（x64）。体积优化的四项措施（均已实测）：

| 措施 | 效果 | 代价 |
|---|---|---|
| Slint 只开需要的 feature（`backend-winit` + `renderer-femtovg` + `renderer-software`，不开 `accessibility`/`system-tray`） | −1.6 MB | 无（无障碍树未实现；托盘未使用） |
| `panic = "abort"` | −4.2 MB | panic 直接终止进程；后台线程已自查无“可失败数据上的 unwrap” |
| 依赖用 `opt-level = "s"`、自有代码保持 `3` | −0.2 MB | 无（MFT 解析/索引查询仍 O3） |
| 已开启 `lto + codegen-units=1 + strip` | — | 构建变慢（~2 分钟） |

保留 CPU 渲染回退（`renderer-software`）约占 0.46 MB，换的是无 OpenGL/远程桌面环境下仍能启动。若要更小：去掉它可到 12.6 MB；全仓改 `opt-level = "s"` 可到 ~10.4 MB（热点变慢，不推荐）。

## 目录结构

```
windFileManger/
├── Cargo.toml
├── build.rs                 # slint-build + winresource(图标/清单)
├── windfilemanger.manifest  # longPathAware 清单
├── ui/app.slint             # 全部 UI
├── src/
│   ├── main.rs              # 事件循环、全局状态、后台线程调度
│   ├── config.rs            # 配置读写与会话持久化
│   ├── fs.rs                # 快速目录列举、类型分类
│   ├── ops.rs               # 文件操作、回收站、剪贴板
│   ├── remote.rs            # SMB / FTP / WebDAV / DLNA
│   ├── instant.rs           # 全盘索引调度与搜索
│   ├── mft.rs               # NTFS $MFT 直读解析
│   ├── sakinfe.rs           #  windsakinfe 批量处理适配
│   ├── preview.rs           # 图片/文本预览
│   └── tasks.rs             # 后台任务与取消
├── tests/                   # 测试
├── windSAkinfe/             # 内置源码副本（路径依赖）
└── assets/                  # 图标
```

## 已知限制

- **拖放**：不支持从资源管理器拖入、也不支持拖出（拖放需要自建 `IDropTarget`/`IDataObject`，尚未实现）。
- **归档**：可解压 zip / 7z / tar / gz / xz（RAR 仅识别、不解），不支持归档内浏览。
- **超长路径**：已声明 `longPathAware`，但突破 260 字符还需系统启用 `LongPathsEnabled`；部分老 API 仍可能失败。
- **撤销**：只覆盖改名与移动；删除需从回收站还原。
- **索引新鲜度**：落盘快照就是“上次退出那一刻”。非管理员时 MFT 直读不可用、目录枚举回退根没有记录号，USN 差量无法回放，因此启动后会对超过 5 分钟未更新的快照安排一次后台重扫补齐关闭期间的增删；重扫期间旧快照仍可秒搜。索引未就绪的阶段搜索降级为递归枚举，此时 `size:` / `dm:` / `path:` 条件会被忽略（界面会提示）。
- **远程**：FTP / WebDAV / DLNA 只读，不支持远程搜索。

## 协议

MIT License，详见 [LICENSE](LICENSE)。可以自由使用、修改、分发和商用，只需保留版权与许可声明；不强制开源衍生作品，也不提供任何担保。
