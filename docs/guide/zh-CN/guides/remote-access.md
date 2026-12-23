# 远程控制

从另一台桌面电脑或手机远程控制 Mac、Windows 或 Linux 上的 Runner。通过局域网或 Tailscale 直连无需 Runner 账号，每条线路均全程端到端加密。

![远程控制线路优先级：局域网、Tailscale 与 Runner 中继，全程端到端加密](https://runnersh.dev/diagrams/docs/remote-routes-zh.svg)

## 三种连接线路

在 **设置 → 远程访问 → 允许其他设备访问本机（Settings → Remote access → Allow connections to this computer）** 中按需开启任意组合。全部关闭时，其他设备无法访问本机。

| 线路 | 需要账号 | 适用场景 | 说明 |
| --- | --- | --- | --- |
| **局域网（LAN）** | 否 | 同一 Wi-Fi 或以太网 | 仅绑定私网接口，低延迟直连 |
| **Tailscale** | 否 | 同一 Tailscale / Headscale 网络 | 复用系统已有的 Tailscale 客户端（MagicDNS 或 IP） |
| **Runner 中继** | 是 | 云端设备发现、备用线路与 iPhone 推送通知 | 邀请制内测（目前仅限中国大陆） |

默认按 **局域网 → Tailscale → Runner 中继** 的优先级连接；当更高优先级的已配置线路恢复可用时，Runner 会无感切换而不中断已打开的终端。在 **设置 → 远程访问** 中拖动 **线路顺序（Route order）** 可调整全局优先级，点进任意已配对电脑页面还可单独调整其线路顺序、测试地址或开关单条线路。

如需申请 Runner 中继内测邀请码，可加入 [Runner Discord](https://discord.gg/6BrfZdHKNf) 或通过 [README 社区板块](https://github.com/yicheng47/runner/blob/main/README.zh-CN.md#社区)扫码进入微信用户群。

## 切换电脑

点击左侧边栏底部的 **电脑（Computers）** 图标——或按 **⇧⌘H** / **Ctrl+Shift+H**（**切换电脑**）——即可查看 **本机**、在线的已配对电脑与离线电脑。按 **Return** 在当前窗口切换，按 **⇧Return**（**Shift+Enter**）在新窗口中打开；各窗口彼此独立。

某台远程电脑行（以及底部的 **电脑** 按钮）亮起绿点时，表示该电脑上有会话或任务等待你的输入或审批。远程窗口会显示该电脑自己的项目、标签页、任务、每周用量和终端配色，同时保留你本机的字体与设置。

你也可以使用 **Runner iOS 版**（[TestFlight](https://testflight.apple.com/join/CRdfZzmS)）或 **Runner Android 版**（[APK](https://github.com/yicheng47/runner-android/releases/latest)）连接已配对电脑。

## 接管与收回终端控制权

远程控制以整个标签页为单位——包括拆分窗格或任务抽屉。当另一台设备打开终端时，主机会显示 **正由 {computer} 控制** 与 **收回（Take back）**，防止两端互相覆盖输入或终端尺寸。

- 点击 **收回**（或在卡片上按 **Enter**），即可在主机桌面拿回整个标签页的控制权并恢复各窗格尺寸。
- 远程查看端离开或断开后，卡片变为 **{computer} 已离开**，点击 **继续在这里使用（Continue here）** 即可在本机继续操作。
- 在远程端，若主机或其他设备接管了终端，终端会保持可读并在顶部提供 **获取控制权（Take control）** 按钮。

终端内的图片仅显示在运行会话的主机上，远程终端只显示文本。

## 远程工作树与任务

在远程桌面窗口中，你可以启动、拆分、停止、恢复、分叉、重命名和归档聊天；打开和关闭 Shell；浏览主机文件夹；启动并指挥小队任务；关联或解除关联任务；回答或忽略消息流提问；以及在任务中添加或移除角色。远程桌面启动器使用已保存的小队，而 CLI（`runner --node <node> mission start`）在支持该功能的主机上同时支持小队启动与空任务启动。

在支持该功能的主机上，启动器也会在 Git 仓库中显示 **检出（Checkout）** 控件，支持选择已有工作树或远程创建 **新建工作树…**；归档时同样提供清理干净工作树并保留分支的选项。创建或编辑角色与小队、**设置**、**已归档**、**文件** 与 **更改** 仍留在主机电脑上操作。

## 通过 CLI 操作远程任务

完成电脑配对后，任务外的脚本与智能体可以使用 `runner node list`（别名 `runner nodes`）列出可访问节点，并用 `runner node show <node>` 查看远程电脑的项目、小队、角色与运行时。通过全局 `--node <node>` 标志（支持名称、指纹、唯一十六进制前缀或 `local`）可直接操作远程 `runner mission list`、`show`、`start`（含 `--worktree [--base]`）、`add-role`、`remove-role`、`stop`、`resume` 与 `archive`，详见[操作已配对的远程节点](drive-runner-from-agents.md#操作已配对的远程节点)。

## 暂停、撤销或重置

- **关闭单条线路：** 在 **设置 → 远程访问** 中点击对应线路卡片的状态即可暂停；已连接的查看端会自动保持在其他可用线路上。关闭所有入站线路会阻止其他设备访问本机，但本机仍可主动连接其他主机。
- **忘记与撤销：** **忘记（Forget）** 删除本机连接另一台主机的出站密钥；**撤销访问权限（Revoke incoming access）**（或 `runner remote revoke <fingerprint>`）取消另一台设备访问本机的权限。两者都不会停止运行中的智能体。
- **重置远程访问：** 生成新的主机身份与指纹、清除中继 PIN、关闭配对窗口、解除全部设备配对并退出中继登录，同时保持你的智能体与会话正常运行。

接下来：了解如何通过局域网、Tailscale 或 Runner 中继（包括通过 SSH 在终端中）[配对电脑与手机](../remote-control/pairing.md)。
