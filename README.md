# Trove

Trove 是一款面向 Windows 的剪贴板历史与任务提醒工具。原生 GPUI 界面，单文件便携运行，不需要 WebView2，也不需要 .NET。

## 功能

- **剪贴板历史**：自动记录文本、图片、文件与网址，支持搜索、筛选、收藏、置顶。
- **快速粘贴**：全局快捷键唤起，键盘直接选中粘贴；支持无焦点模式与便捷粘贴面板。
- **任务提醒**：自建清单、截止时间与到期提醒；可从任意剪贴板条目一键「建为任务提醒」，并按清单归类。
- **托盘常驻**：后台监听剪贴板，随系统启动（可选），托盘菜单快速打开窗口与设置。
- **本地优先**：历史与任务数据保存在本机，默认不上传；局域网互传为可选项。
- **外观与体验**：浅色/深色主题、中文/英文界面、可调窗口尺寸与悬浮位置。

## 下载

到 [Releases](../../releases/latest) 下载最新的 Windows x64 便携包：

1. 下载 `Trove-<版本>-windows-x64.zip`。
2. **完整解压整个目录**（不要只取出 exe，同目录 DLL 需要保留）。
3. 运行 `Trove.exe`。

已有数据目录与旧版本兼容，升级时直接替换程序文件即可。

## 从源码构建

需要：

- Rust 1.90.0（含 `x86_64-pc-windows-msvc` target）
- Visual Studio C++ Build Tools 与 Windows SDK
- PowerShell 7（打包脚本使用）

```powershell
cd host
cargo build --locked --release -p cliphost-gpui --bin cliphost-gpui --target x86_64-pc-windows-msvc
```

产物位于 `host/target/x86_64-pc-windows-msvc/release/cliphost-gpui.exe`（内部构建名，发布时重命名为 `Trove.exe`）。

更多构建与目录说明见 [SOURCE.md](SOURCE.md)。

## 目录结构

```text
host/
  crates/cliphost-gpui/    # GPUI 主程序（剪贴板窗口、设置、任务与提醒）
  crates/cliphost-core/    # 核心逻辑：捕获、存储、热键、局域网等
  crates/                  # HTTP/Bridge/更新器等工作区成员
  shared/windows/          # 原生代码与测试资源
  resources/               # 产品图标
frontend/src/docs/         # 程序内帮助文档源（编译期嵌入）
docs/                      # 用户文档
release-notes/             # 版本说明
packaging/                 # 便携包与发布脚本
```

## 反馈

- 使用说明与常见问题：[docs/README.md](docs/README.md)
- 版本变更：[CHANGELOG.md](CHANGELOG.md)
- 问题与建议：请在 [Issues](../../issues) 提交

## 许可

第三方组件许可见发布包内的 `THIRD-PARTY-LICENSES.txt`。
