# 配对电脑与手机

通过局域网、Tailscale 或 Runner 中继（包括通过 SSH 在终端中），将 Mac、Windows、Linux 电脑或 iPhone、Android 手机与主机电脑配对。配对为单向授权；如需双向互访，请在两台电脑上分别配对。

## 选择配对方式

| 方式 | 支持线路 | 需要 Runner 账号 | 适用场景 |
| --- | --- | --- | --- |
| **Tailscale MagicDNS 名称** | Tailscale | 否 | 个人同一 Tailscale 账号下的桌面电脑互配，无需 SSH、链接或配对窗口 |
| **一次性二维码或 `runner://pair` 链接** | 局域网、Tailscale 或 Runner 中继 | 否（局域网 / Tailscale） | 手机扫码、同局域网或 Tailscale 电脑、带标签或共享 Tailscale 节点、SSH 远程主机 |
| **6 位中继 PIN** | 仅 Runner 中继 | 是（同一账号） | 外出时无需在主机打开配对窗口即可配对新设备 |

每次配对都会生成独立密钥并固定主机指纹。在批准或重新配对前，请务必核对两端显示的指纹一致。

## 通过 Tailscale MagicDNS 名称配对（无需链接或账号）

在主机完成一次设置后，登录同一 Tailscale 个人账号的另一台桌面电脑只需输入主机的 MagicDNS 名称即可配对，无需 SSH、配对窗口、PIN 或 Runner 账号。名称仅用于定位电脑；只有在主机核验真实 Tailscale 连接两端均属于同一个人所有者且客户端未被撤销后，Runner 才会授予访问权限。

1. **在主机启用按名称配对：** 打开 **设置 → 远程访问（Settings → Remote access）**，在 **允许其他设备访问本机** 下开启 **Tailscale**。在全新安装且已验证个人 Tailscale 所有者时，**开启 Tailscale？** 弹窗会显示已验证所有者与持久访问说明，并默认勾选 **允许我的设备免链接配对**（关闭该开关则仅启用 Tailscale 监听）。在已有或升级安装上，按名称配对默认保持关闭，直到你点击 **Tailscale → 正在监听** 并在核对已验证所有者后手动开启 **允许我的设备免链接配对**。
2. **复制主机 MagicDNS 名称（可选）：** 当 Tailscale 正在监听且按名称配对生效时，**配对设备（Pair a device）** 会显示 **MagicDNS 名称 → 复制名称** 一行（包含非默认端口，例如 `mac-studio.tail1a2b.ts.net:41921`）；该名称独立于 5 分钟邀请链接有效期，且不包含任何密钥。
3. **在另一台桌面电脑配对：** 打开 **设置 → 远程访问**，点击 **+ 添加电脑（+ Add computer）**，选择 **输入 MagicDNS 名称（Enter a MagicDNS name）**，输入短名称（`mac-studio`）或完整 MagicDNS 名称（可附带 `:端口`，省略时默认 `41920`），点击 **继续（Continue）**，核对主机名、目标地址与指纹后点击 **连接并配对（Connect & pair）**。

客户端会固定主机密钥并仅保存经过核验的完整 MagicDNS 名称和端口——不会打开或消耗任何配对窗口，已有设备升级后也无需重新配对。之后你仍可在已配对电脑页面补充 **局域网** 或 **Runner 中继**（向 **Tailscale** 线路输入框粘贴 `名称:端口` 会自动拆分地址与端口，同时保留纯 IPv6 地址及仅输入名称时的原端口）。

在 **Tailscale → 正在监听**（或在断开、未安装、端口冲突与错误详情）中关闭 **允许我的设备免链接配对** 会立即停止新的及进行中的按名称配对，同时保留 Tailscale 监听、已有配对以及链接/二维码配对。带标签或共享的 Tailscale 设备、不同所有者、因启用 IP 转发而无法验证专属隧道绑定的 macOS 主机或客户端，以及 Tailscale 拒绝验证当前配置文件的主机仍继续在开启监听后使用显式链接、二维码或中继 PIN 配对。

## 通过局域网或 Tailscale 配对（无需账号）

1. **在主机电脑上：** 打开 **设置 → 远程访问（Settings → Remote access）**，在 **允许其他设备访问本机** 下开启 **局域网** 和/或 **Tailscale**，然后点击 **配对设备（Pair a device）**。窗口会打开一个 5 分钟、一次性有效的配对会话，显示二维码、`runner://pair` 链接与主机指纹（启用 Tailscale 按名称配对时还会显示 **MagicDNS 名称 → 复制名称**）。
2. **配对手机或另一台电脑**（窗口为一次性有效；要继续配对另一台设备时，点击 **重新生成（New link）** 用新窗口替换旧链接）：
   - **在 iPhone 或 Android 手机上：** 打开 Runner（[iOS TestFlight](https://testflight.apple.com/join/CRdfZzmS) 或 [Android APK](https://github.com/yicheng47/runner-android/releases/latest)），选择添加电脑并扫描二维码。
   - **在另一台电脑上：** 打开 **设置 → 远程访问**，点击 **+ 添加电脑（+ Add computer）**，选择 **使用配对链接（Use a pairing link）**，粘贴 `runner://pair` 链接，核对主机名与指纹后点击 **连接并配对（Connect & pair）**。

关闭配对弹窗、点击 **重新生成（New link）**、超过 5 分钟或完成一次配对都会立即结束当前配对窗口，不影响已配对设备。

> [!TIP]
> 要为已配对电脑补充或更新局域网 / Tailscale 直连地址，可在 **设置 → 远程访问** 中点进该电脑页面，点击 **粘贴配对链接（Paste pairing link）**（或展开 **局域网** / **Tailscale** 手动输入地址并点击 **测试并保存**）。

## 通过 Runner 中继配对（6 位 PIN）

1. **在两端登录账号：** 打开 **设置 → 账户（Settings → Account）**（或 **设置 → 远程访问** 中的 **Runner 中继** 卡片），点击 **登录（Sign in）**，在浏览器核对指纹并批准这台电脑。（Runner 中继目前为中国大陆邀请制内测。）
2. **在主机设置中继 PIN：** 在 **Runner 中继** 卡片点击 **设置 PIN（Set PIN）**（或 **更改 PIN**），设置 6 位数字。Runner 绝不会将 PIN 发送给中继服务器。
3. **在另一台设备配对：** 打开 **设置 → 远程访问**（或底部 **电脑** 弹出列表），选择未配对的电脑，核对指纹并输入 6 位 PIN 完成配对。

连续五次输错 PIN 会在主机上锁定 PIN 输入，直到你在 **Runner 中继** 卡片上点击 **解锁（Unlock）**（已配对设备与一次性链接不受影响）。

## 从终端配对（SSH 与无界面主机）

SSH 只是在无界面或远程主机上运行 CLI 的方式；配对本身仍要求主机已开启至少一条可用线路（**局域网**、**Tailscale** 或 **Runner 中继**）。请在自己的交互式终端中运行以下命令（Runner 会拒绝在智能体会话内执行登录与配对）；在未打开桌面应用的 Linux 主机上，请先运行 `systemctl --user start runnerd` 启动用户服务。

在主机打开配对窗口，并从客户端完成配对：

```sh
# On the host computer: open a 5-minute pairing window (prints QR, runner://pair link, and fingerprint)
runner remote pair

# On the client computer: pair with the link from the host
runner remote pair '<runner://pair?...>'
```

在无界面主机上启用或关闭 Tailscale MagicDNS 按名称配对（始终以运行 `runnerd` 的用户身份验证所有者；`--allow-my-devices` 必须在智能体会话外的交互式终端中运行，而 `--disallow-my-devices` 无需提示或 TTY，即使 Tailscale 不可用也可关闭）：

```sh
# Verify the active personal Tailscale owner, review lasting command access, and allow same-owner pairing by name
runner remote tailscale --allow-my-devices

# Stop new and pending MagicDNS name pairings (keeps the listener and existing pairings)
runner remote tailscale --disallow-my-devices
```

如果 Tailscale 拒绝普通无界面服务用户访问当前配置文件（例如 Linux 上普通用户未获得配置文件读取权限），或 macOS 上启用了 IP 转发导致无法验证专属 Tailscale 隧道绑定，Runner 会说明具体原因并指引你开启监听后运行 `runner remote pair` 生成新的一次性链接，绝不会要求提权或关闭 IP 转发。

为无界面主机登录 Runner 中继并设置 6 位中继 PIN：

```sh
runner remote login
runner remote pin
runner remote status
```

查看已配对设备、撤销访问权限、忘记出站主机，或将本机从 Runner 中继断开（删除其注册凭据）：

```sh
runner remote computers
runner remote devices
runner remote revoke <fingerprint>
runner remote forget <computer-id>
runner remote logout
```

## 安装身份、双向识别与重新配对

Runner 会复用每个安装实例的主机密钥在双向识别同一台 Runner 安装，包括仅作为客户端主动外连的电脑（首次需要时自动创建安装身份，但不会开启任何入站监听，也不会在未启用主机访问时显示主机指纹）。识别安装身份本身绝不会授予访问权限：每个方向以及每次显式配对都会生成独立的客户端密钥，新增、禁用或调整线路顺序既不会改变身份，也不会改变访问权限。

升级任意一台电脑都无需重新配对——已保存的密钥会在跨版本混用时立即继续工作。当两端均支持安装身份验证后，主机将在正常已认证连接的后台完成验证并记录关联，不会弹出确认框或再次发送配对通知。当其中一端仍为旧版本，或升级后的对端尚未作为客户端重新连接本机前，其入站与出站条目会保持为独立行，而不会合并显示为 **双向（Both ways）**。

忘记某台主机只会删除本机的出站密钥，不会撤销反向访问，也不会删除对方主机上的入站记录。再次配对同一安装实例时会生成新的客户端密钥并保留此前的入站授权，因此每个入站密钥都会保留独立条目与各自的 **撤销访问权限** 操作。保持分开显示是完全安全的，现有授权也会继续正常工作——仅在确实想终止某条授权时再使用 **撤销访问权限**（若此后仅剩一条已验证的一对一入站密钥，Runner 会自动重新合并显示为 **双向**）。

## 防火墙与网络检查清单

如果局域网直连超时或被拒绝：

- **macOS：** 同意系统的 **本地网络（Local Network）** 权限提示；若此前拒绝过，请前往 **系统设置 → 隐私与安全性 → 本地网络** 重新开启 Runner。
- **Linux：** 在防火墙中放行 **局域网** 卡片显示的 TCP 端口（默认为 `41920`），例如 `sudo ufw allow 41920/tcp`。
- **Windows：** 在提示时允许 Runner 在专用网络上通过 **Windows Defender 防火墙**。

点击 **局域网** 卡片上的 **正在监听（Listening）** 可复制地址，或在 `41920` 被占用时更换端口（`1024`–`65535`）。更多排障见[故障排查](../guides/troubleshooting.md#远程连接超时或无法配对)。

返回[远程控制概览](../guides/remote-access.md)。
