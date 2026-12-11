# AI 代理与 MCP

ClipHost 附带本地 MCP（Model Context Protocol）服务 `cliphost-mcp.exe`，让 WorkBuddy 等支持 MCP 的 AI 客户端读写备忘录、任务，并在授权后检索剪贴板历史。MCP 使用标准输入输出通信，所有对 ClipHost 的调用只走本机回环地址。

## 启用

1. 打开 **设置 → AI 代理**，勾选 **启用 AI 代理**。默认关闭，关闭时该通道返回 `403`。
2. 按需开启权限：**读取剪贴板历史**、**创建与修改**、**删除**、**剪贴板转存**。写入、删除与剪贴板读取默认都关闭。
3. 使用设置页的 **MCP 配置片段** 注册客户端，该片段不包含令牌。

令牌只保存在数据文件夹的 `agent-token.json`，**不要写进 `mcp.json`，也不要发给他人**。端点文件 `agent-endpoint.json` 由程序启动时写入、退出时删除，供 MCP 客户端确认真实运行的是当前这份程序。

## 注册到 WorkBuddy

把下面片段合并进 `~/.workbuddy/mcp.json`，`args` 中的数据目录换成设置页显示的实际路径：

```json
{
  "mcpServers": {
    "cliphost": {
      "command": "cliphost-mcp.exe",
      "args": ["--data-root", "<数据文件夹绝对路径>"]
    }
  }
}
```

`cliphost-mcp.exe` 与 `cliphost-app.exe` 位于同一目录，便携包和 Quicker 安装版都可用。调用工具前先启动 ClipHost；程序未运行时工具返回 `HOST_NOT_RUNNING`，代理未开启或没有令牌时返回 `AGENT_DISABLED`。

## 工具与所需权限

| 工具 | 用途 | 所需权限 |
| --- | --- | --- |
| `host_status` | 检查宿主是否运行及当前权限 | 无 |
| `search_all` | 统一搜索备忘录、任务、剪贴板与收藏 | 读取；剪贴板来源另需"读取剪贴板历史" |
| `list_memos` / `get_memo` | 查看备忘录 | 读取 |
| `create_memo` / `update_memo` | 新建或修改备忘录 | 创建与修改 |
| `delete_memo` | 删除备忘录（需确认） | 删除 |
| `list_tasks` / `get_task` / `get_due_tasks` | 查看任务与到期项 | 读取 |
| `create_task` / `update_task` / `snooze_task` / `complete_task` / `reopen_task` | 新建、修改、稍后提醒、完成与重新打开任务 | 创建与修改 |
| `delete_task` | 删除任务（需确认） | 删除 |
| `clipboard_search` / `clipboard_get` | 检索和读取剪贴板历史 | 读取剪贴板历史 |
| `add_from_clipboard` | 把剪贴板条目存为备忘录或任务 | 读取剪贴板历史 + 创建与修改 + 剪贴板转存 |
| `content_undo` | 撤销最近一次删除或修改 | 创建与修改 |

权限不足时工具返回 `FORBIDDEN`。删除类工具第一次调用返回 `CONFIRMATION_REQUIRED`，带上确认后再次调用才会执行。

## 威胁模型

- **约束范围**：令牌与权限开关只约束 MCP 通道。程序另有一个面向本机界面的既有本地接口，**同一台电脑上的其它程序仍可调用它**；请不要把数据文件夹、端口或配对信息暴露到局域网或公网。
- **监听范围**：本地接口只监听 `127.0.0.1`，不提供远程访问；带外部网页来源的请求会被拒绝。
- **令牌**：随机生成，仅保存在本机数据文件夹；轮换后旧令牌立即失效。客户端配置只保存命令和数据目录。
- **端点校验**：MCP 服务每次调用前读取端点文件，并与本地健康检查比对进程号与启动时间，程序退出或重启后旧端点不会被误用。
- **默认最小权限**：代理关闭时整条通道不可用；即使开启，写入、删除和剪贴板读取也分别默认关闭，需要手动逐项打开。
- **数据边界**：MCP 自身不联网、不上传剪贴板内容；是否把工具结果发送给 AI 服务，由你使用的客户端决定。
