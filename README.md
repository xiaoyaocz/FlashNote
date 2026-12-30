<div align="center">

<img src="packaging/FlashNote.png" width="104" height="104" alt="FlashNote 标志">

# FlashNote

**轻量、现代、原生高性能的 Windows 记事本与多格式文档工作台**

![版本](https://img.shields.io/badge/%E7%89%88%E6%9C%AC-v1.3.8-2f80ed)
[![平台](https://img.shields.io/badge/%E5%B9%B3%E5%8F%B0-Windows%2010%20%2F%2011%20(x64)-0078D4)](#-安装与系统要求)
[![技术栈](https://img.shields.io/badge/%E6%8A%80%E6%9C%AF%E6%A0%88-Rust%20%C2%B7%20GPUI%20Kit-DE3F24)](#-许可证与致谢)
[![界面语言](https://img.shields.io/badge/%E7%95%8C%E9%9D%A2%E8%AF%AD%E8%A8%80-%E7%AE%80%E4%B8%AD%20%C2%B7%20%E7%B9%81%E4%B8%AD%20%C2%B7%20EN-2ea44f)](#-核心特性)
[![许可证](https://img.shields.io/badge/%E8%AE%B8%E5%8F%AF%E8%AF%81-MIT-blue)](LICENSE)

简体中文 · [English](README_EN.md)

[![从 Microsoft Store 下载 FlashNote](https://get.microsoft.com/images/zh-cn%20dark.svg)](https://apps.microsoft.com/detail/9NNSSB67QXLM)

[核心特性](#-核心特性) · [性能表现](#-性能表现) · [安装与系统要求](#-安装与系统要求) · [从源码构建](#-从源码构建) · [文档](#-文档) · [许可证](#-许可证与致谢)

</div>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/screenshot-dark.png">
  <img src="docs/images/screenshot-light.png" alt="FlashNote 主界面：左侧为笔记侧栏，右侧为 Markdown 源码与实时预览分栏">
</picture>

<br>

基于 **Rust** 与 **GPUI Kit** 原生 GPU 渲染与 Windows Fluent 设计语言构建，默认完全离线运行，按需启用 WebDAV 同步与 AI 助手，界面支持简体中文、繁體中文与 English。

## ✨ 核心特性

- **随手记与可靠存储**：打开即写、停输自动落盘、SQLite 全文瞬搜、置顶/回收站与版本快照；外部文件默认仅存恢复草稿，<kbd>Ctrl</kbd>+<kbd>S</kbd> 才覆写原件；支持按需 UAC「以管理员身份保存」（主进程始终非管理员运行）。
- **专业文本与代码编辑**：28+ 语言 Tree-sitter 高亮与折叠、多光标、正则/跨文件替换预览、只看匹配行、选区算式求值、网址识别、多编码无损转码，以及 ≥ 4 MiB 自动分页大日志阅读与“跟随末尾”。
- **多格式离线预览**：Markdown（源码/分栏/预览联动、任务框双向同步、大纲、离线 LaTeX 公式与 Mermaid 图表、HTML/PDF 导出）、SVG 实时分栏、常见光栅图、Office（Word/Excel/PPT）、PDF、CSV/TSV 彩虹列与表格编辑、任意二进制只读 HEX。
- **双模式 AI 助手**：兼容 OpenAI Chat Completions 协议（DeepSeek、本机 Ollama 等，简体中文环境亦提供可选一键接入服务），支持右键 12 语种翻译与 9 项选区直处理，以及 <kbd>Ctrl</kbd>+<kbd>J</kbd> Agent 对话（`@` 引用、笔记库检索、思考模式、差异审阅卡片/按块应用与撤销、本机 DPAPI 加密存档）。
- **WebDAV 双向同步**：默认关闭、按需启用；强 ETag 条件写并发保护、同步前全量预览、忽略路径、Markdown 附件同步与冲突三选一对比（详见 [WebDAV 配置与冲突处理](docs/WebDAV配置和冲突处理.md)）。
- **Windows Fluent 体验**：Win11 22H2+ 支持 Mica / Mica Alt / 亚克力 / 纯色，跟随系统明暗、高对比度与强调色；一体化标签栏、浮动工具面板与 16 套文件图标（覆盖 38 种安全关联格式）。
- **深度集成与隐私安全**：提供 MSIX 安装版与真便携 ZIP，支持应用内管理 38 种安全关联格式、托盘常驻、开机静默启动到托盘、Win11 新版右键菜单与可视化快捷键录制；默认完全离线、零遥测，WebDAV 与 AI 密钥仅存于 Windows 凭据管理器。

<table>
<tr>
<td width="50%" valign="top"><img src="docs/images/preview-svg.png" alt="SVG 实时分栏预览"><br><sub><b>SVG 实时分栏预览</b>：背景切换、色板检查、补全 <code>viewBox</code> 与导出 PNG。</sub></td>
<td width="50%" valign="top"><img src="docs/images/ai-assistant.png" alt="AI 助手悬浮面板"><br><sub><b>AI 助手悬浮面板</b>：<kbd>Ctrl</kbd>+<kbd>J</kbd> 唤起，支持 <code>@</code> 引用、思考模式与差异审阅卡片。</sub></td>
</tr>
</table>

## ⚡ 性能表现

| 指标 | 实测表现 | 说明 |
| --- | --- | --- |
| 窗口冷启动 | **~160 ms** | Rust 入口至首帧布局中位数（进程启动至标题就绪约 202–222 ms） |
| 托盘二次打开 | **25–30 ms** | 单实例 IPC 接力切入新标签 |
| 单空白标签占用 | **~17.7 MiB** | 私有工作集 60s 均值，整机 CPU `0.08%` |
| 含 1 GiB + 10 GiB 日志 | **~33.0 MiB** | 私有工作集 300s 均值，整机 CPU `0.24%`；12,000 行混排首帧 `8.83 ms` |

<sub>测试环境：Windows 11 x64（<code>10.0.26200</code>）、16 逻辑处理器、独立便携实例。详见<a href="docs/实测与兼容清单.md">实测与兼容清单</a>与<a href="docs/Windows进程采样.md">Windows 进程采样</a>。</sub>

## 📦 安装与系统要求

- **系统要求**：Windows 10 22H2（内部版本 19045）及以上或 Windows 11（仅 **x64**），需兼容 Direct3D 11。
- **MSIX 安装版**：推荐通过 [Microsoft Store](https://apps.microsoft.com/detail/9NNSSB67QXLM) 安装，由微软官方签名并自动更新（包含 Windows 11 新版右键菜单、38 种安全文件关联候选、`flashnote.exe` 执行别名与开机静默启动任务，卸载自动清理系统集成）。若从 [GitHub Releases](https://github.com/xiaoyaocz/FlashNote/releases) 下载自签名 MSIX，**首次**需将同版本 `.cer` 公钥证书导入本机「受信任的人（Trusted People）」后再双击安装。
- **便携版**：从 [GitHub Releases](https://github.com/xiaoyaocz/FlashNote/releases) 下载 ZIP 并完整解压，保留同目录的 `VCRUNTIME140.dll` 与 `portable.flag` 即可运行，数据存于 `Notes/` 与 `Data/`；默认不写入注册表，可在设置中按需管理关联格式（含自定义安全扩展名与一键清除）及开机静默启动。

<details>
<summary><b>⌨️ 常用快捷键与命令行参数</b>（应用内按 <code>F1</code> 查看全部并自定义）</summary>

<br>

| 操作 | 按键 |
| --- | --- |
| 新建 / 打开 / 保存 / 另存为 / 全部保存 | <kbd>Ctrl</kbd>+<kbd>N</kbd> / <kbd>Ctrl</kbd>+<kbd>O</kbd> / <kbd>Ctrl</kbd>+<kbd>S</kbd> / <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>S</kbd> / <kbd>Ctrl</kbd>+<kbd>Alt</kbd>+<kbd>S</kbd> |
| 切换标签 / 关闭 / 恢复关闭 | <kbd>Ctrl</kbd>+<kbd>Tab</kbd> / <kbd>Ctrl</kbd>+<kbd>W</kbd> / <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>T</kbd> |
| 笔记栏 / 搜索笔记 | <kbd>Ctrl</kbd>+<kbd>B</kbd> / <kbd>Ctrl</kbd>+<kbd>P</kbd> |
| 命令面板 / 快捷键帮助 / 设置 | <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>P</kbd> / <kbd>F1</kbd> / <kbd>Ctrl</kbd>+<kbd>,</kbd> |
| 查找替换 / 跨文件替换预览 / 只看匹配行 | <kbd>Ctrl</kbd>+<kbd>H</kbd> / <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>F</kbd> / <kbd>Ctrl</kbd>+<kbd>Alt</kbd>+<kbd>V</kbd> |
| 跳转行列或偏移 / 书签 / 下一书签 | <kbd>Ctrl</kbd>+<kbd>G</kbd> / <kbd>Ctrl</kbd>+<kbd>F2</kbd> / <kbd>F4</kbd> |
| 选择语法 / 折叠 / 展开 / 格式化 JSON | <kbd>Ctrl</kbd>+<kbd>K</kbd> / <kbd>Ctrl</kbd>+<kbd>Alt</kbd>+<kbd>[</kbd> / <kbd>Ctrl</kbd>+<kbd>Alt</kbd>+<kbd>]</kbd> / <kbd>Ctrl</kbd>+<kbd>Alt</kbd>+<kbd>F</kbd> |
| 选区求值：复制 / 替换 / 追加 `= 结果` | <kbd>Ctrl</kbd>+<kbd>Alt</kbd>+<kbd>C</kbd> / <kbd>Ctrl</kbd>+<kbd>Alt</kbd>+<kbd>=</kbd> / <kbd>Ctrl</kbd>+<kbd>Alt</kbd>+<kbd>Enter</kbd> |
| Markdown 分栏预览 / 自动换行 / 专注模式 | <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>V</kbd> / <kbd>Alt</kbd>+<kbd>Z</kbd> / <kbd>F11</kbd> |
| AI Agent 对话 / WebDAV 同步 / 版本历史 / 打印 | <kbd>Ctrl</kbd>+<kbd>J</kbd> / <kbd>Ctrl</kbd>+<kbd>Alt</kbd>+<kbd>Y</kbd> / <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>H</kbd> / <kbd>Ctrl</kbd>+<kbd>Alt</kbd>+<kbd>P</kbd> |
| 全局呼出 / 隐藏窗口（可自定义） | <kbd>Ctrl</kbd>+<kbd>Alt</kbd>+<kbd>F</kbd> |

```powershell
.\FlashNote.exe --quick
.\FlashNote.exe --silent
.\FlashNote.exe --line 20 --column 3 -- 'D:\Notes\app.log'
.\FlashNote.exe --wait -- 'D:\Notes\readme.md'
```

<sub>`--quick` 启动快捷速记小窗；`--silent` 静默启动至系统托盘，不弹出主窗口；`--wait` 等待对应标签关闭后退出；`--` 后参数均按文件路径解析。</sub>

</details>

## 🔧 从源码构建

前置依赖：Rust `1.100.1` MSVC（`rust-toolchain.toml`）、VS Build Tools（C++ 桌面开发）、Windows SDK、PowerShell 7。

```powershell
cargo build --release --locked                                    # 发布构建：target\release\FlashNote.exe
pwsh -NoProfile -File .\tools\Test-All.ps1                        # 运行全部 4 个 workspace 测试套件
pwsh -NoProfile -File .\packaging\Build-Windows.ps1 -AppPath .\target\release\FlashNote.exe  # 生成 MSIX 与便携 ZIP
```

仓库已配置 [ci.yml](.github/workflows/ci.yml)（推送/PR 构建、测试与打包校验）与 [release.yml](.github/workflows/release.yml)（`v*` 标签自动发布），详见[Windows 构建与打包](packaging/README.md)与[贡献指南](CONTRIBUTING.md)。

## 📚 文档

| 文档 | 说明 |
| --- | --- |
| [实测与兼容清单](docs/实测与兼容清单.md) | 374+ 自动测试、Win10/11 兼容性与性能抽测 |
| [WebDAV 配置与冲突处理](docs/WebDAV配置和冲突处理.md) | 首次连接、忽略规则、冲突处理与排查 |
| [系统集成与语法验收](docs/系统集成与语法验收.md) | 关联格式管理、Win11 右键菜单、开机静默启动与语法验收 |
| [存储与恢复测试](docs/存储与恢复测试.md) | 原子写入与 7 点强制中止恢复验证 |
| [同步和阅读测试](docs/同步和阅读测试.md) | WebDAV 协议回归与 GB 级大文件阅读测试 |
| [Windows 进程采样](docs/Windows进程采样.md) | PDH 采样脚本、口径与内存/CPU 数据 |
| [Windows 构建与打包](packaging/README.md) | MSIX / 便携版打包、Microsoft Store 签名与 CI/Release |
| [CONTRIBUTING.md](CONTRIBUTING.md) · [SECURITY.md](SECURITY.md) | 贡献规范、目录结构与安全漏洞报告 |

## 📄 许可证与致谢

本项目基于 [MIT 许可证](LICENSE) 开源。第三方说明：`vendor/gpui_platform_windows/` 基于 Apache-2.0（详见 [GPUI-Windows-LICENSE.txt](docs/GPUI-Windows-LICENSE.txt) 与 [LICENSE-APACHE](vendor/gpui_platform_windows/LICENSE-APACHE)）；Markdown 渲染与字体许可位于 `assets/markdown/`。

感谢 [GPUI Kit](https://gpui-kit.com/)、[windows-rs](https://github.com/microsoft/windows-rs)、[Tree-sitter](https://tree-sitter.github.io/)、[pulldown-cmark](https://github.com/pulldown-cmark/pulldown-cmark)、[resvg](https://github.com/linebender/resvg)、[rusqlite](https://github.com/rusqlite/rusqlite) 与 [reqwest](https://github.com/seanmonstar/reqwest) 等开源项目。
