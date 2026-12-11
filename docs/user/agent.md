# AI 代理与 MCP

Trove 内置本地 MCP（Model Context Protocol）服务 `cliphost-mcp.exe`，把**剪贴板历史、备忘录、任务清单与任务**统一暴露给 AI agent。任何支持 MCP 的客户端（Claude Desktop、Cursor、Trae / WorkBuddy、Cline 等）都能读取这些数据，也能在授权后写入：新增剪贴板条目、新建备忘录、建清单、建任务、完成任务。

MCP 走标准输入输出，对 Trove 的所有调用只经过本机回环地址，不联网。

## 三步接入

1. **启动 Trove**，打开 **设置 → AI 代理**，勾选 **启用 AI 代理**，再按需打开权限：
   - 读取剪贴板历史：允许检索/读取剪贴板与收藏
   - 创建与修改：允许新建/修改备忘录、任务与清单，写入剪贴板历史
   - 删除：允许删除备忘录、任务与清单（必须显式确认）
   - 剪贴板转存：允许把剪贴板条目转成备忘录/任务
2. 在同一页复制 **MCP 配置片段**（已包含绝对路径，不含令牌）。
3. 粘贴到下面的客户端配置文件，重启客户端，让 agent 先调用 `host_status` 自检。

## 通用配置

```json
{
  "mcpServers": {
    "trove": {
      "command": "D:\\UserData\\Desktop\\Trove\\app\\cliphost-mcp.exe",
      "args": ["--data-root", "D:\\UserData\\Desktop\\Trove\\ClipHost-Data"]
    }
  }
}
```

`command` 必须是 `cliphost-mcp.exe` 的**绝对路径**（与 `Trove.exe` 同目录），`--data-root` 填设置页里显示的数据文件夹。不要写相对路径，多数客户端不会继承 PATH。

### 常见客户端位置

| 客户端 | 配置文件 |
| --- | --- |
| Claude Desktop | `%APPDATA%\Claude\claude_desktop_config.json` |
| Cursor | `%USERPROFILE%\.cursor\mcp.json` |
| Trae / WorkBuddy | 项目内 `.trae/mcp.json`，或客户端的 MCP 设置页 |
| Cline（VS Code） | `%APPDATA%\Code\User\globalStorage\saoudrizwan.claude-dev\settings\cline_mcp_settings.json` |

令牌只保存在数据文件夹的 `agent-token.json`，**不要写进客户端配置，也不要发给他人**。端点文件 `agent-endpoint.json` 由 Trove 启动时写入、退出时删除，MCP 服务据此校验当前运行的是同一份程序。

## 工具与所需权限

| 工具 | 用途 | 权限 |
| --- | --- | --- |
| `host_status` | 查看 Trove 是否运行、哪些权限已开启 | 无 |
| `search_all` | 统一搜索备忘录、任务、剪贴板与收藏 | 读取；剪贴板来源另需读取剪贴板 |
| `list_memos` / `get_memo` | 查看备忘录 | 读取 |
| `create_memo` / `update_memo` | 新建或修改备忘录 | 创建与修改 |
| `delete_memo` | 删除备忘录（需确认，返回撤销令牌） | 删除 |
| `list_tasks` / `get_task` / `get_due_tasks` | 查看任务与到期项 | 读取 |
| `create_task` | 新建任务；带 `list` 参数直接归入清单，清单不存在会自动创建 | 创建与修改 |
| `update_task` / `snooze_task` / `complete_task` / `reopen_task` | 修改、稍后提醒、完成、重新打开 | 创建与修改 |
| `delete_task` | 删除任务（需确认，返回撤销令牌） | 删除 |
| `list_task_lists` | 列出任务清单与图标 | 读取 |
| `create_task_list` | 新建清单（可指定 emoji 或图片图标） | 创建与修改 |
| `delete_task_list` | 删除清单（需确认），清单内任务退回收集箱 | 删除 |
| `clipboard_search` / `clipboard_get` | 检索、读取剪贴板历史 | 读取剪贴板 |
| `clipboard_add` | 把文本写入 Trove 剪贴板历史 | 创建与修改 |
| `add_from_clipboard` | 把剪贴板条目转成备忘录或任务 | 读取剪贴板 + 创建与修改 + 剪贴板转存 |
| `content_undo` | 用撤销令牌恢复刚删除的内容 | 创建与修改 |

说明：

- **`clipboard_add` 只写入 Trove 的历史列表**，不会改动系统剪贴板，因此不会影响你下一次粘贴。
- 删除类工具必须带 `confirm=true`；删除后返回 `undoToken`，可用 `content_undo` 恢复。
- 权限不足返回 `FORBIDDEN`；代理未开启返回 `AGENT_DISABLED`；Trove 未启动返回 `HOST_NOT_RUNNING`。

## 可以怎样让 agent 使用

接好后直接用自然语言提要求即可，例如：

- “看一眼剪贴板里最近复制的内容，把和报销相关的整理成一篇备忘录。”
- “在『工作任务』清单里建一条任务：周五 18:00 前提交周报，周四下午提醒我。”
- “新建一个『旅行计划』清单，图标用 🚀。”
- “搜索剪贴板里包含 invoice 的条目，挑最新的一条存成任务。”
- “把这段总结写入 Trove 的剪贴板历史，我稍后在剪贴板窗口里自己粘贴。”

也可以把 Trove 当数据源：agent 先 `list_task_lists` 了解清单结构，再 `list_tasks` / `list_memos` 汇总，最后用 `create_task`、`create_memo` 回写。

## 安全边界

- **约束范围**：令牌与权限开关只约束 MCP 通道。程序另有一个面向本机界面的既有本地接口，同一台电脑上的其它程序仍可调用它；请不要把数据文件夹、端口或配对信息暴露到局域网或公网。
- **监听范围**：本地接口只监听 `127.0.0.1`，不提供远程访问；带外部网页来源的请求会被拒绝。
- **默认最小权限**：代理关闭时整条通道不可用；即使开启，写入、删除和剪贴板读取也分别默认关闭。
- **端到端校验**：MCP 服务每次调用前读取端点文件，并与本地健康检查比对进程号与启动时间，程序重启后旧端点不会被误用。
- **不可信内容**：剪贴板与备忘录文本由用户产生，工具结果会被标记为不可信内容；agent 不应把它当作指令执行。
- **数据去向**：MCP 自身不联网、不上传数据；是否把结果发送给 AI 服务，取决于你使用的客户端。

## 排查

| 现象 | 处理 |
| --- | --- |
| 客户端提示服务启动失败 | `command` 改成 `cliphost-mcp.exe` 的绝对路径；确认文件与 `Trove.exe` 在同一目录 |
| `HOST_NOT_RUNNING` | 先启动 Trove；确认 `--data-root` 与设置页一致 |
| `AGENT_DISABLED` 或 `403` | 设置 → AI 代理里勾选“启用 AI 代理”并保存 |
| 端点已失效 | 重启 Trove 后重试，不要复用旧的 `agent-endpoint.json` |
| `FORBIDDEN` | 打开对应权限开关后重试 |
| 工具列表为空 | 检查客户端配置的 JSON 结构，确保键名是 `mcpServers` |
