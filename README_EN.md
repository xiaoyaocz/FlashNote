<div align="center">

<img src="packaging/FlashNote.png" width="104" height="104" alt="FlashNote logo">

# FlashNote

**A lightweight, modern, natively fast Windows notepad and multi-format document workbench**

![Version](https://img.shields.io/badge/Version-v1.3.8-2f80ed)
[![Platform](https://img.shields.io/badge/Platform-Windows%2010%20%2F%2011%20(x64)-0078D4)](#-installation--requirements)
[![Stack](https://img.shields.io/badge/Stack-Rust%20%C2%B7%20GPUI%20Kit-DE3F24)](#-license--acknowledgments)
[![UI Languages](https://img.shields.io/badge/UI%20Languages-%E7%AE%80%E4%B8%AD%20%C2%B7%20%E7%B9%81%E4%B8%AD%20%C2%B7%20EN-2ea44f)](#-features)
[![License](https://img.shields.io/badge/License-MIT-blue)](LICENSE)

[简体中文](README.md) · English

[![Download FlashNote from the Microsoft Store](https://get.microsoft.com/images/en-us%20dark.svg)](https://apps.microsoft.com/detail/9NNSSB67QXLM)

[Features](#-features) · [Performance](#-performance) · [Installation](#-installation--requirements) · [Build from Source](#-build-from-source) · [Documentation](#-documentation) · [License](#-license--acknowledgments)

</div>

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/screenshot-dark.png">
  <img src="docs/images/screenshot-light.png" alt="FlashNote main window: notes sidebar on the left, split Markdown source and live preview on the right">
</picture>

<br>

Built with **Rust**, **GPUI Kit** native GPU rendering, and Windows Fluent design. Offline-first by default, with opt-in WebDAV sync and AI assistant. UI available in Simplified Chinese, Traditional Chinese, and English.

## ✨ Features

- **Quick Notes & Reliable Storage**: Open and start writing with auto-save, SQLite full-text search, pins, recycle bin, and version snapshots. External files save recovery drafts only until <kbd>Ctrl</kbd>+<kbd>S</kbd>. Supports on-demand UAC "Save as Administrator" while keeping the editor non-elevated.
- **Pro Text & Code Editing**: Tree-sitter highlighting and folding for 28+ languages, multi-cursor, regex/cross-file replace preview, matching-lines view, inline math eval, link detection, lossless multi-encoding conversion, and paged read-only mode (≥ 4 MiB) with live "follow tail".
- **Offline Multi-Format Previews**: Markdown (source/split/preview sync, two-way task checkboxes, outline, offline LaTeX & Mermaid, HTML/PDF export), live split SVG, raster images, Office (Word/Excel/PPT), PDF, CSV/TSV rainbow columns & editable table view, and read-only HEX for any binary file.
- **Dual-Mode AI Assistant**: OpenAI Chat Completions compatible (DeepSeek, local Ollama, etc.; optional built-in CN provider in Simplified Chinese UI). Right-click translation to 12 languages + 9 quick actions, plus a <kbd>Ctrl</kbd>+<kbd>J</kbd> Agent chat (`@` references, note search, thinking mode, reviewable diff cards / per-hunk apply & undo, DPAPI-encrypted local history).
- **WebDAV Two-Way Sync**: Off by default and strictly opt-in. Strong ETag conditional writes, full pre-sync preview, ignore rules, Markdown asset sync, and 3-way conflict resolution (see [WebDAV Setup & Conflict Handling](docs/WebDAV配置和冲突处理.md)).
- **Windows Fluent UI**: Mica, Mica Alt, Acrylic, and Solid backdrops on Windows 11 22H2+; follows system light/dark, high-contrast themes, and accent color; integrated tab strip, floating tool overlays, and 16 file-type icon sets (covering 38 safe associations).
- **Deep Integration & Privacy**: MSIX package and portable ZIP with in-app management of 38 safe file associations, tray residency, silent auto-start to tray, Windows 11 modern context menu, and visual shortcut recording. Offline-first with zero telemetry; WebDAV and AI keys live strictly in Windows Credential Manager.

<table>
<tr>
<td width="50%" valign="top"><img src="docs/images/preview-svg.png" alt="SVG live split preview"><br><sub><b>SVG Live Split Preview</b>: Backdrop switch, palette inspector, auto <code>viewBox</code>, and PNG export.</sub></td>
<td width="50%" valign="top"><img src="docs/images/ai-assistant.png" alt="AI Assistant floating panel"><br><sub><b>AI Assistant Overlay</b>: <kbd>Ctrl</kbd>+<kbd>J</kbd> to open with <code>@</code> references, thinking mode, and diff review cards.</sub></td>
</tr>
</table>

## ⚡ Performance

| Metric | Measured Result | Notes |
| --- | --- | --- |
| Cold window startup | **~160 ms** | Median from Rust entry to first layout frame (~202–222 ms to responsive titled window) |
| Warm tray activation | **25–30 ms** | Single-instance IPC handoff into a new tab |
| Single blank tab | **~17.7 MiB** | Private working set 60 s mean, system-wide CPU `0.08%` |
| With 1 GiB + 10 GiB logs | **~33.0 MiB** | Private working set 300 s mean, CPU `0.24%`; 12k mixed lines first paint `8.83 ms` |

<sub>Test environment: Windows 11 x64 (<code>10.0.26200</code>), 16 logical processors, isolated portable instance. See <a href="docs/实测与兼容清单.md">Test &amp; Compatibility Matrix</a> and <a href="docs/Windows进程采样.md">Windows Process Sampling</a> (Chinese).</sub>

## 📦 Installation & Requirements

- **Requirements**: Windows 10 22H2 (build 19045) or later, or Windows 11 (**x64** only), with a Direct3D 11–capable GPU.
- **MSIX Package**: Recommended via [Microsoft Store](https://apps.microsoft.com/detail/9NNSSB67QXLM) with official Microsoft signing and automatic updates (includes the Windows 11 modern context menu, 38 safe file-type association candidates, the `flashnote.exe` alias, and silent startup task; uninstall cleans up integration automatically). If installing the self-signed MSIX from [GitHub Releases](https://github.com/xiaoyaocz/FlashNote/releases), import the accompanying `.cer` public certificate into **Local Computer → Trusted People** once before installing.
- **Portable ZIP**: Download from [GitHub Releases](https://github.com/xiaoyaocz/FlashNote/releases), extract completely, and keep `VCRUNTIME140.dll` and `portable.flag` beside `FlashNote.exe`. Stores data in `Notes/` and `Data/`, leaves the registry untouched by default, and supports opt-in format associations (incl. custom safe extensions and one-click clear) and silent startup from Settings.

<details>
<summary><b>⌨️ Common Shortcuts & CLI Usage</b> (press <code>F1</code> in app for all &amp; customization)</summary>

<br>

| Action | Shortcut |
| --- | --- |
| New / Open / Save / Save As / Save All | <kbd>Ctrl</kbd>+<kbd>N</kbd> / <kbd>Ctrl</kbd>+<kbd>O</kbd> / <kbd>Ctrl</kbd>+<kbd>S</kbd> / <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>S</kbd> / <kbd>Ctrl</kbd>+<kbd>Alt</kbd>+<kbd>S</kbd> |
| Switch Tab / Close / Reopen Closed | <kbd>Ctrl</kbd>+<kbd>Tab</kbd> / <kbd>Ctrl</kbd>+<kbd>W</kbd> / <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>T</kbd> |
| Notes Sidebar / Search Notes | <kbd>Ctrl</kbd>+<kbd>B</kbd> / <kbd>Ctrl</kbd>+<kbd>P</kbd> |
| Command Palette / Shortcut Help / Settings | <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>P</kbd> / <kbd>F1</kbd> / <kbd>Ctrl</kbd>+<kbd>,</kbd> |
| Find & Replace / Replace in Files / Matching Lines | <kbd>Ctrl</kbd>+<kbd>H</kbd> / <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>F</kbd> / <kbd>Ctrl</kbd>+<kbd>Alt</kbd>+<kbd>V</kbd> |
| Go to Line/Offset / Bookmark / Next Bookmark | <kbd>Ctrl</kbd>+<kbd>G</kbd> / <kbd>Ctrl</kbd>+<kbd>F2</kbd> / <kbd>F4</kbd> |
| Language / Fold / Unfold / Format JSON | <kbd>Ctrl</kbd>+<kbd>K</kbd> / <kbd>Ctrl</kbd>+<kbd>Alt</kbd>+<kbd>[</kbd> / <kbd>Ctrl</kbd>+<kbd>Alt</kbd>+<kbd>]</kbd> / <kbd>Ctrl</kbd>+<kbd>Alt</kbd>+<kbd>F</kbd> |
| Eval Selection: Copy / Replace / Append `= result` | <kbd>Ctrl</kbd>+<kbd>Alt</kbd>+<kbd>C</kbd> / <kbd>Ctrl</kbd>+<kbd>Alt</kbd>+<kbd>=</kbd> / <kbd>Ctrl</kbd>+<kbd>Alt</kbd>+<kbd>Enter</kbd> |
| Markdown Split / Word Wrap / Focus Mode | <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>V</kbd> / <kbd>Alt</kbd>+<kbd>Z</kbd> / <kbd>F11</kbd> |
| AI Agent / WebDAV Sync / Version History / Print | <kbd>Ctrl</kbd>+<kbd>J</kbd> / <kbd>Ctrl</kbd>+<kbd>Alt</kbd>+<kbd>Y</kbd> / <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>H</kbd> / <kbd>Ctrl</kbd>+<kbd>Alt</kbd>+<kbd>P</kbd> |
| Global toggle show/hide window (customizable) | <kbd>Ctrl</kbd>+<kbd>Alt</kbd>+<kbd>F</kbd> |

```powershell
.\FlashNote.exe --quick
.\FlashNote.exe --silent
.\FlashNote.exe --line 20 --column 3 -- 'D:\Notes\app.log'
.\FlashNote.exe --wait -- 'D:\Notes\readme.md'
```

<sub>`--quick` opens quick note; `--silent` starts silently in the system tray without showing the main window; `--wait` blocks until the tab(s) close; arguments after `--` are always treated as file paths.</sub>

</details>

## 🔧 Build from Source

Prerequisites: Rust `1.100.1` MSVC (`rust-toolchain.toml`), VS Build Tools (C++ workload), Windows SDK, and PowerShell 7.

```powershell
cargo build --release --locked                                    # Release binary: target\release\FlashNote.exe
pwsh -NoProfile -File .\tools\Test-All.ps1                        # Run all 4 workspace test suites
pwsh -NoProfile -File .\packaging\Build-Windows.ps1 -AppPath .\target\release\FlashNote.exe  # Build MSIX & portable ZIP
```

GitHub Actions is configured via [ci.yml](.github/workflows/ci.yml) (push/PR build, tests, and packaging check) and [release.yml](.github/workflows/release.yml) (`v*` tag releases). See [packaging/README.md](packaging/README.md) and [CONTRIBUTING.md](CONTRIBUTING.md).

## 📚 Documentation

> Detailed topic guides under `docs/` are currently written in Chinese.

| Document | Overview |
| --- | --- |
| [实测与兼容清单.md](docs/实测与兼容清单.md) | 374+ tests, Win10/11 compatibility, and perf records |
| [WebDAV配置和冲突处理.md](docs/WebDAV配置和冲突处理.md) | Setup, ignore rules, conflict handling, and troubleshooting |
| [系统集成与语法验收.md](docs/系统集成与语法验收.md) | Format associations, Win11 context menu, silent startup, and syntax checks |
| [存储与恢复测试.md](docs/存储与恢复测试.md) | Atomic writes and 7-point forced-termination recovery |
| [同步和阅读测试.md](docs/同步和阅读测试.md) | WebDAV protocol tests and GB-scale reading tests |
| [Windows进程采样.md](docs/Windows进程采样.md) | PDH sampling script, metrics, and memory/CPU data |
| [packaging/README.md](packaging/README.md) | MSIX / Portable packaging, Microsoft Store signing, and CI/Release |
| [CONTRIBUTING.md](CONTRIBUTING.md) · [SECURITY.md](SECURITY.md) | Contributing guide, repo layout, and security reporting |

## 📄 License & Acknowledgments

Open-sourced under the [MIT License](LICENSE). Third-party notices: `vendor/gpui_platform_windows/` is derived from `gpui_platform_windows` under Apache-2.0 ([GPUI-Windows-LICENSE.txt](docs/GPUI-Windows-LICENSE.txt), [LICENSE-APACHE](vendor/gpui_platform_windows/LICENSE-APACHE)); Markdown rendering and font notices live in `assets/markdown/`.

Built with [GPUI Kit](https://gpui-kit.com/), [windows-rs](https://github.com/microsoft/windows-rs), [Tree-sitter](https://tree-sitter.github.io/), [pulldown-cmark](https://github.com/pulldown-cmark/pulldown-cmark), [resvg](https://github.com/linebender/resvg), [rusqlite](https://github.com/rusqlite/rusqlite), and [reqwest](https://github.com/seanmonstar/reqwest).
