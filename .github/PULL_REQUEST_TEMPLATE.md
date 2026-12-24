## 变更说明 / Summary

<!-- 简要说明本次 PR 的改动目的与核心实现 -->

## 关联 Issue / Related Issue

<!-- 如 Fixes #123，没有可留空 -->

## 自测清单 / Checklist

- [ ] 已运行受影响的测试套件（全量：`pwsh -NoProfile -File .\tools\Test-All.ps1`）
- [ ] 如涉及版本号变更，已同步更新并运行 `pwsh -NoProfile -File .\tools\Check-Version.ps1`
- [ ] 已在受影响的 workspace 运行 `cargo clippy --locked --workspace --all-features --all-targets -- -D warnings`
- [ ] 如涉及打包、清单或格式关联，已运行 `pwsh -NoProfile -File .\packaging\Build-Windows.ps1 -AppPath .\target\debug\FlashNote.exe -ValidateOnly`
- [ ] 确认未提交本机路径、测试数据、凭据或密钥
- [ ] 如变更了用户可见行为，已同步更新相关文档或 `src/locales.tsv`
