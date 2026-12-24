# FlashNote 的 Windows 构建与打包

在 Windows 10 22H2 / Windows 11 x64、PowerShell 7 中从仓库根目录执行。需要 Rust MSVC 工具链、Visual Studio C++ 可再发行运行库与 Windows SDK（`MakeAppx`、`MakePri`、`SignTool`）。

FlashNote **仅提供两种发行形态**：

1. **MSIX 安装版**（`FlashNote-<版本>-x64.msix`）：提交至 Microsoft Partner Center，审核通过后由 Microsoft Store 官方签名并分发，自动获得 Package Identity（包含 Windows 11 新版右键菜单、38 种安全文件关联候选、`flashnote.exe` 执行别名、开机静默启动任务与自动更新）。
2. **便携版**（`FlashNote-<版本>-x64-portable.zip`）：完整解压后保留同目录的 `VCRUNTIME140.dll` 与 `portable.flag` 即可运行，数据存于 `Notes/` 与 `Data/`；默认不写入注册表，可在应用设置中按需管理文件关联格式与开机静默启动。

目标系统为 Windows 10 22H2 x64（内部版本 19045）和 Windows 11 x64。打包脚本使用 `vswhere` 从 Visual Studio 的 `VC\Redist\MSVC` 目录选择最新的 x64 `VCRUNTIME140.dll`（也可用 `-VCRuntimePath` 指定），校验其架构、文件名与微软签名后随两种包一起分发。

## 本地构建与校验

```powershell
# 一次构建 MSIX + 便携 ZIP + SHA-256
pwsh.exe -NoLogo -NoProfile -File .\packaging\Build-Windows.ps1

# 复用已编译的 FlashNote.exe 并指定目标（All | Msix | Portable）
pwsh.exe -NoLogo -NoProfile -File .\packaging\Build-Windows.ps1 -AppPath .\target\release\FlashNote.exe -Target All

# 仅校验清单、resources.pri、MSIX 布局与便携 ZIP 完整性（不写入 dist）
pwsh.exe -NoLogo -NoProfile -File .\packaging\Build-Windows.ps1 -AppPath .\target\debug\FlashNote.exe -ValidateOnly
```

修改图标原稿（`FlashNote-master.png`）或文件类型图标后，先运行 `pwsh.exe -NoProfile -File .\packaging\Draw-Icon.ps1`，再编译主程序与打包。脚本会同时生成 `FlashNote.ico`、`FlashNote.png`、`icons/*.ico`（供 `resources.rc` 嵌入，组 ID `101–116`）与 `store-assets/*.png`（供 MSIX 与文件关联显示）。

新增内置文件关联格式时，需同步更新 `crates/flash-windows/src/associations.rs` 的 `FORMAT_CATALOG` 与 `packaging/Store.appxmanifest`（单元测试会强制校验两者 1:1 一致，并校验图标资源 ID）。

## 本地侧载测试与 WACK 预检

```powershell
# 生成/复用本机 10 年期自签名证书（仅签外层 MSIX，不影响 exe 与便携版）
pwsh.exe -NoLogo -NoProfile -File .\packaging\Build-Windows.ps1 -SelfSignTest

# 或指定已有 PFX 证书文件（用于 CI 或固定侧载证书）
pwsh.exe -NoLogo -NoProfile -File .\packaging\Build-Windows.ps1 -SigningPfxPath .\cert.pfx -SigningPfxPassword '<password>'
```

脚本会同时输出自签名 `.msix` 与配套公钥证书 `FlashNote-<ver>-x64.cer`（不含私钥），并打印以管理员权限将 `.cer` 导入 `Cert:\LocalMachine\TrustedPeople`、侧载安装（`Add-AppxPackage`）以及运行 Windows App Certification Kit（`appcert.exe`）预检的命令。

```powershell
Import-Certificate -FilePath ".\packaging\dist\FlashNote-<ver>-x64.cer" -CertStoreLocation Cert:\LocalMachine\TrustedPeople
Add-AppxPackage -Path ".\packaging\dist\FlashNote-<ver>-x64.msix"
```

## GitHub Actions 与 Microsoft Store 商店签名配置

工作流均运行在 `windows-latest` 上：

- [ci.yml](../.github/workflows/ci.yml)：在推送至 `main` / `master`、发起 PR 或手动触发时执行版本一致性校验、4 个 workspace 单元测试、`FlashNote` 构建及 `Build-Windows.ps1 -ValidateOnly` 打包验证。
- [release.yml](../.github/workflows/release.yml)：在推送 `v*` 标签或手动触发时编译发布版并直接打包 **MSIX + 便携 ZIP + SHA-256**，上传 Workflow Artifact；推送标签时自动发布 GitHub Release。若已配置 Partner Center Entra ID 凭据，正式版本标签（或手动勾选 `publish_to_store`）还会通过 `msstore` CLI 自动提交至 Microsoft Store。
- [setup-windows-env/action.yml](../.github/actions/setup-windows-env/action.yml)：校验固定 Rust 工具链、Windows SDK（`makeappx.exe`、`makepri.exe`、`signtool.exe`）与 x64 `vcruntime140.dll`。

### 在 GitHub 后台配置商店标识与自动提审

前往仓库 **Settings → Secrets and variables → Actions** 配置：

**必需（Variables 或 Secrets，取自 Partner Center「产品管理 → 产品标识」）：**

- `STORE_PACKAGE_NAME`：商店 `Identity Name`
- `STORE_PUBLISHER`：商店 `Publisher`（形如 `CN=...`）
- `STORE_PUBLISHER_DISPLAY_NAME`：商店 `PublisherDisplayName`
- `STORE_DISPLAY_NAME`（可选，默认 `闪记 FlashNote`）：商店保留的应用显示名称（`Package/Properties/DisplayName`）

**推荐（GitHub Release 固定自签名证书，Secrets）：**

- `MSIX_SIGN_CERT_BASE64`：10 年期自签名代码签名 PFX 证书的 Base64 内容（仅对 `.msix` 外层签名并加 RFC 3161 时间戳，公钥 `.cer` 随 Release 发布；用户首次导入 `.cer` 到「受信任的人」后，后续版本可无缝升级；未配置时工作流自动回退临时自签名证书）
- `MSIX_SIGN_CERT_PASSWORD`：上述 PFX 证书密码

**可选（配置后 Release 工作流自动通过 `msstore` 提交 Partner Center 并由微软商店完成官方签名）：**

- `STORE_PRODUCT_ID`（Variable）：商店 Product ID
- `STORE_SELLER_ID`（Secret）：Partner Center Seller ID
- `AZURE_AD_TENANT_ID`（Secret）：已关联 Partner Center 的 Entra ID Tenant ID
- `AZURE_AD_CLIENT_ID`（Secret）：Entra ID 应用 Client ID
- `AZURE_AD_CLIENT_SECRET`（Secret）：Entra ID 应用 Client Secret

> Microsoft Partner Center 不导出商店官方私钥；上传构建好的 `FlashNote-<ver>-x64.msix` 后，微软会在审核通过时免费使用 Microsoft Store 官方证书完成签名并分发。

### 发版流程

1. 同步更新 `Cargo.toml`、`Cargo.lock`、`resources.rc` 与 `packaging/Build-Windows.ps1` 的默认 `-Version` 参数，校验通过后提交：

```powershell
pwsh -NoProfile -File .\tools\Check-Version.ps1 -Tag v1.3.8
```

2. 创建并推送标签：

```powershell
git tag v1.3.8
git push origin v1.3.8
```

- `vX.Y.Z` 会生成四段式 Windows 版本号 `X.Y.Z.0`；`vX.Y.Z.W` 保留第四段。
- 带 `-rc.1`、`-beta.1` 等后缀的标签会标记为 Pre-release，不会触发商店正式提交。

### Partner Center 审核备注参考

说明 FlashNote 为本地优先的桌面文本 / 代码 / Markdown 编辑器，需要 `runFullTrust` 以读写用户通过文件选择器、右键菜单或命令行打开的本地文件；「以管理员身份保存」仅在用户点击确认后触发标准 UAC 提权写入，启动时不要求管理员权限；开机静默启动（`windows.startupTask`）默认禁用，仅在用户在应用设置中主动开启后生效。
