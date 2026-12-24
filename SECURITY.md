# 安全政策 / Security Policy

## 支持的版本 / Supported Versions

| 版本 / Version | 安全更新 / Supported |
| --- | --- |
| `1.3.x` | ✅ 支持 / Yes |
| `< 1.3.0` | ❌ 不再维护 / No |

## 报告漏洞 / Reporting a Vulnerability

**请勿在公开 Issue 中披露可被利用的安全漏洞。**
**Please do NOT report exploitable security vulnerabilities in public Issues.**

请通过仓库页面的 **Security → Advisories → Report a vulnerability**（GitHub Private Vulnerability Reporting）私密提交，并尽量包含：

- 漏洞类型与影响范围（如本机权限边界、文件路径穿越、WebDAV / AI 凭据泄露、解析器崩溃等）
- 受影响的 FlashNote 版本、安装方式与 Windows 版本
- 最小复现步骤、PoC 或脱敏日志（请勿附带真实密码、API 密钥或私密笔记）

收到报告后，维护者会尽快确认问题、评估影响并协调修复与发布。

Please submit reports privately via **Security → Advisories → Report a vulnerability** on GitHub, including:

- Vulnerability type and impact scope
- Affected FlashNote version, distribution mode, and Windows version
- Minimal reproduction steps, PoC, or sanitized logs (no real credentials or private notes)

## 安全设计边界 / Security Design Summary

- **默认完全离线**：不内置遥测、广告或自动崩溃上报。
- **凭据隔离**：WebDAV 密码与 AI API 密钥仅存入当前用户的 Windows 凭据管理器，不写入明文配置文件。
- **本地加密存档**：AI 对话历史以当前 Windows 用户 DPAPI 加密存于本机 `Data/chat`，不随 WebDAV 同步。
- **预览安全**：Office / SVG / Markdown 预览默认不执行宏或脚本、不自动拉取外部资源；带凭据的 HTTP 请求禁用重定向（`RedirectPolicy::none()`）。
- **外部文件保护**：打开外部磁盘文件默认只写恢复草稿，手动保存或外部变更时先核验内容与摘要。
