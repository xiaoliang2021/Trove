# Trove

Trove 是一款 Windows 桌面工具，把**剪贴板历史、任务提醒、备忘录**三件事合进一个窗口，并加入了 AI 能力，可以被 agent 调用。功能仍在持续开发完善中，欢迎试用与反馈。

## 界面预览

<table>
  <tr>
    <td width="50%" valign="top">
      <img src="docs/images/clipboard.png" width="320" alt="Trove 剪贴板历史界面">
      <p><strong>剪贴板历史</strong>：自动记录最近复制的文本、图片、文件与网址，按时间从新到旧排列。顶部可以按类型筛选或直接搜索，条目上的「＋」菜单可复制、粘贴、置顶、收藏或删除，也能一键存为备忘录或建为任务提醒。</p>
    </td>
    <td width="50%" valign="top">
      <img src="docs/images/tasks.png" width="320" alt="Trove 任务提醒界面">
      <p><strong>任务提醒</strong>：待办按清单归类管理，每条任务都可以设置截止时间，到期会弹出提醒。勾选即可完成，列表标题栏和底部按钮用于新建任务、展开清单与调整视图。</p>
    </td>
  </tr>
  <tr>
    <td width="50%" valign="top">
      <img src="docs/images/memos.png" width="320" alt="Trove 备忘录界面">
      <p><strong>备忘录</strong>：随手记录想法、保存常用文本与长段落，支持 Markdown、标签、置顶与归档。顶部输入框可直接新建备忘，卡片右侧菜单用于编辑、归档或删除。</p>
    </td>
    <td width="50%" valign="top">
      <img src="docs/images/agent.png" width="100%" alt="Trove AI 代理设置界面">
      <p><strong>AI 与 Agent 调用</strong>：在「设置 → AI 代理」开启后，随包附带的 <code>cliphost-mcp.exe</code> 会把剪贴板、任务与备忘录通过 MCP 提供给 Claude Desktop、Cursor、Trae/WorkBuddy、Cline 等客户端。界面中可查看并复制访问令牌与完整的 MCP 配置片段，按需授权读取、写入、删除和剪贴板互转；Agent 既能检索数据，也能新建备忘录、清单、任务与剪贴板条目。接入步骤见 <a href="docs/user/agent.md">docs/user/agent.md</a>。</p>
    </td>
  </tr>
</table>

> 截图中的条目为演示数据，仅用于展示界面布局。

## 来源与致谢

Trove 由开源软件 **eaclip** 二次编译而来，在其基础上继续开发。

- 上游仓库：[ceastld/eaclip](https://github.com/ceastld/eaclip)
- 上游发布与版本历史：[ceastld/eaclip/releases](https://github.com/ceastld/eaclip/releases)
- 上游反馈渠道：[QuickerHub/cea-action-issues](https://github.com/QuickerHub/cea-action-issues/issues)

特别感谢原作者 **ceastld** 的长期投入与开源。剪贴板捕获、历史存储、原生 Windows 集成、全局快捷键、GPUI 界面与整套工程化流程等基础能力都来自上游；没有作者持续维护的这份开源项目，就没有 Trove。上游的架构设计与代码质量为本项目提供了坚实的基础，在此致以诚挚的敬意。

如果你只需要原版剪贴板工具，建议直接使用并支持上游项目。

## Trove 在此基础上新增

- **三合一**：剪贴板历史、任务提醒、备忘录在同一应用内完成，不再来回切换工具。
- **任务清单体系**：自建清单（支持 emoji 与自定义图片图标）、清单重命名/删除；清单删除后「建为任务提醒」的选项同步更新，清单内任务自动退回收集箱。
- **一键建任务**：在剪贴板「＋」菜单悬停「建为任务提醒」即可按清单归类，直接点击仍走默认收集箱。
- **时间视图**：「今天 / 最近 7 天」按任务创建时间统计，新建任务即时可见。
- **AI 与 agent 调用**：随包提供 `cliphost-mcp.exe`，用 MCP 把剪贴板历史、备忘录、任务清单与任务统一暴露给 Claude Desktop、Cursor、Trae/WorkBuddy、Cline 等客户端；agent 可读取、检索，也可在授权后**写入**：新增剪贴板条目、建备忘录、建清单、建任务与完成任务。接入步骤、工具清单与客户端配置见 [docs/user/agent.md](docs/user/agent.md)。
- **品牌与体验**：产品更名为 Trove（程序、快捷方式、界面文案统一），精简帮助页，修复折叠窗口按钮溢出、清单抽屉点击穿透等问题。

## 功能

- **剪贴板历史**：自动记录文本、图片、文件与网址，支持搜索、筛选、收藏、置顶。
- **快速粘贴**：全局快捷键唤起，键盘直接选中粘贴；支持无焦点模式与便捷粘贴面板。
- **任务提醒**：清单、截止时间与到期提醒弹窗。
- **托盘常驻**：后台监听剪贴板，可随系统启动，托盘菜单快速打开窗口与设置。
- **本地优先**：历史与任务数据保存在本机，默认不上传；局域网互传为可选项。
- **外观与体验**：浅色/深色主题、中文/英文界面、可调窗口尺寸。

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

- 本项目的使用问题与建议：请到 [Issues](../../issues) 提交。
- 上游通用问题（属于 eaclip 原有能力）：请走上游 [反馈仓库](https://github.com/QuickerHub/cea-action-issues/issues)。

版本变更见 [CHANGELOG.md](CHANGELOG.md)，用户文档见 [docs/README.md](docs/README.md)。

## 许可

第三方组件许可见发布包内的 `THIRD-PARTY-LICENSES.txt`。上游代码与资源遵循其原仓库的许可与说明。
