# 贡献指南 / Contributing

感谢你对 FlashNote 的关注与贡献！

## 开发环境要求

- **操作系统**：Windows 10 22H2（19045）及以上或 Windows 11（x64）
- **Rust**：`1.100.1` MSVC 工具链（已通过 [rust-toolchain.toml](rust-toolchain.toml) 固定）
- **Visual Studio Build Tools**：勾选“使用 C++ 的桌面开发”工作负载
- **Windows SDK**：打包与清单校验需要 `MakeAppx`、`MakePri`、`SignTool`
- **PowerShell 7**：运行测试、版本校验与打包脚本

## 仓库结构

仓库包含 4 个独立的 Cargo workspace：

| 路径 | 职责 |
| --- | --- |
| `Cargo.toml` / `src/` | 主程序 `FlashNote`（GPUI 界面、编辑器、预览器、AI 助手与多语言词库） |
| `crates/flash-store/` | 本地 SQLite 索引、原子写盘、恢复草稿、历史快照与便携路径重映射 |
| `crates/flash-sync/` | WebDAV 客户端、强 ETag 条件写、同步引擎与冲突处理 |
| `crates/flash-windows/` | Windows 系统集成、文件关联管理、开机静默启动与 `shell/`（COM 外壳扩展） |

其他目录：`assets/markdown/`（打印样式与渲染许可）、`packaging/`（图标、MSIX 清单与打包脚本）、`tools/`（测试、校验与采样脚本）、`vendor/gpui_platform_windows/`（Windows 启动补丁）、`docs/`（专题指南与测试报告）。

## 本地校验与测试

在仓库根目录使用 PowerShell 7 运行：

```powershell
# 版本一致性校验
pwsh -NoProfile -File .\tools\Check-Version.ps1

# 全部 4 个 workspace 测试套件（包含 ignored 用例；离线可加 -Offline）
pwsh -NoProfile -File .\tools\Test-All.ps1

# 严格 Clippy 检查（全部 4 个 workspace）
cargo clippy --locked --workspace --all-features --all-targets --manifest-path crates/flash-store/Cargo.toml -- -D warnings
cargo clippy --locked --workspace --all-features --all-targets --manifest-path crates/flash-sync/Cargo.toml -- -D warnings
cargo clippy --locked --workspace --all-features --all-targets --manifest-path crates/flash-windows/Cargo.toml -- -D warnings
cargo clippy --locked --workspace --all-features --all-targets --manifest-path Cargo.toml -- -D warnings

# 生产构建与打包清单 / MSIX 与便携 ZIP 校验
cargo build --locked --bin FlashNote
pwsh -NoProfile -File .\packaging\Build-Windows.ps1 -AppPath .\target\debug\FlashNote.exe -ValidateOnly
```

## 开发约定

1. **第三方补丁 `vendor/gpui_platform_windows/`**
   - 该目录基于上游 `gpui_platform_windows`（Apache-2.0）。修改时请保留 `LICENSE-APACHE` 与文件头修改说明，并同步更新 [vendor/gpui_platform_windows/README.md](vendor/gpui_platform_windows/README.md)。
   - 随发布包分发的 [docs/GPUI-Windows-LICENSE.txt](docs/GPUI-Windows-LICENSE.txt) 请勿删除。

2. **多语言词库 `src/locales.tsv`**
   - 新增或修改界面文案时，请同时维护简体中文、繁體中文与 English 三列。
   - 新增或修改内置关联格式时，需同步维护 `crates/flash-windows/src/associations.rs` 与 `packaging/Store.appxmanifest`，并通过 `Build-Windows.ps1 -ValidateOnly` 验证。

3. **版本号同步**
   - 升级版本时需同步更新 `Cargo.toml`、`Cargo.lock`、`resources.rc`（含 `FILEVERSION`、`PRODUCTVERSION`、`FileVersion`）以及 `packaging/Build-Windows.ps1` 的默认 `-Version` 参数。
   - 提交前运行 `pwsh -NoProfile -File .\tools\Check-Version.ps1 -Tag vX.Y.Z` 确认无偏差。

4. **隐私与安全**
   - 请勿在测试、注释、截图或提交记录中包含个人路径、用户名、WebDAV 密码、API 密钥或证书私钥。

## 提交与协议

提交 Pull Request 前请确保变更聚焦、已通过相关测试，并在 PR 模板中说明验证方式。你提交的贡献默认遵循本项目的 [MIT 许可证](LICENSE)。
