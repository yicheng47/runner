# 外观

选择 Runner 如何跟随浅色与深色模式，再为每种模式选择一个主题：一次选择同时设定应用和终端配色。文字大小与窗口材质各有独立控制。

## 显示语言

打开 **设置 → 通用（Settings → General）** ，使用 **语言（Language）** 下拉框选择 **跟随系统（System）** 、 **English** 或 **简体中文** 。更改会立即应用到所有已打开的 Runner 窗口，包括菜单和搜索标签。草稿、终端内容和运行中的会话都会保留。重新启动后 Runner 会记住选择。

**跟随系统** 是新设置和已有设置的默认值。它读取操作系统的首选界面语言：中文对应简体中文；其他语言或不可用时使用英语。Runner 会在启动、选择跟随系统以及窗口激活时检查。System 的中文标签为 **跟随系统** ；两个显式语言选项保留各自语言的名称。

此设置覆盖 Runner 界面和日期显示。智能体输出、用户自定义名称和提示词、后端错误详情、CLI 输出及文档保留原文。操作系统原生对话框跟随操作系统语言。

## 主题

打开 **设置 → 外观（Settings → Appearance）** 。 **模式（Mode）** （ **自动（Auto）** 、 **浅色（Light）** 或 **深色（Dark）** ）可跟随系统，或始终使用浅色或深色。下方的 **浅色模式主题（Light mode theme）** 展示六张主题卡片， **深色模式主题（Dark mode theme）** 展示六张主题卡片，点选卡片即可同时设置左右侧边栏、面板、控件与终端网格；当前生效的模式标题旁会显示 **当前生效（Active now）** 标记：

- **浅色模式主题**（“Runner 为浅色时使用”）：Runner Light、Catppuccin Latte、Rosé Pine Dawn、Tokyo Night Day、Gruvbox Light 与 Solarized Light。Runner Light 将非终端界面保留为偏冷的灰色，并让会话窗格标题栏与 Rosé Pine Dawn 的奶油色终端背景无缝衔接。
- **深色模式主题**（“Runner 为深色时使用”）：Runner、Catppuccin Mocha、Rosé Pine Moon、Tokyo Night、Gruvbox Dark 与 Solarized Dark。所有深色主题都将工作区卡片抬升在更深的侧边栏底壳之上。

Runner 会记住每种模式的主题。已打开的终端会立即更新，Claude Code 也会跟随浅色和深色模式的切换。在 macOS 和 Linux 上，使用 Codex CLI 0.175.0 或更高版本时，切换或预览主题会同步更新输入框和已提交提示词的配色，即使在同一模式下切换主题也是如此。

部分智能体（包括 Windows 上的 Codex 和旧版 Codex）在启动时确定配色。如果聊天的配色与主题不一致，请停止并恢复该聊天。恢复聊天时，Runner 会使用上次的终端配色，因此在 **自动（Auto）** 模式下，如果系统在 Runner 关闭期间切换了外观，就可能出现这种情况。另一台电脑的终端使用那台电脑的终端配色。详见[远程控制](remote-access.md#切换电脑)。

## 窗口材质

在 macOS 上， **窗口材质（Window material）** 提供 **玻璃（Glass）** 与 **实色（Solid）** 。玻璃为左侧边栏和窗口边框增加层次。Runner 遵循 macOS 的 **降低透明度（Reduce Transparency）** ，开启后玻璃会采用实色外观。

Windows 使用实色，不显示 macOS 的材质选择器。

## 界面大小与终端文字

**设置 → 通用 → 界面缩放（Settings → General → App zoom）** 调整应用控件大小。使用 **⌘+** / **Ctrl++** 放大， **⌘−** / **Ctrl+−** 缩小， **⌘0** / **Ctrl+0** 重置。

终端画布有独立文字大小。打开 **设置 → 终端（Settings → Terminal）** ，其中分为 **文字（Text）** 、 **光标（Cursor）** 、 **键盘（Keyboard）** （仅 macOS）和 **回滚与选择（Scrollback & selection）** ，终端配色跟随“外观”中所选的主题。 **字号（Font size）** 调整终端文字大小， **行高（Line height）** 调整行间距；已打开的终端会立即重新排版并更新 Shell 的行数。可搜索的 **字体（Font family）** 列表将 JetBrains Mono 放在 **内置（Bundled）** 下，将电脑上的等宽字体放在 **已安装（Installed）** 下。已保存但缺失的字体标为 **未安装（Not installed）**，并使用 JetBrains Mono，直到重新安装该字体或选择其他字体。字体更改会应用到已打开的终端。若左侧边栏大小合适而智能体文字太小，请调整终端字号，而非应用缩放。

在 **字体（Font family）** 下方，**回退字体（Fallback fonts）** 允许通过 **添加字体（Add font）** 维护最多 8 个按优先级排序的回退字体。拖动标签即可调整顺序，点击移除按钮即可删除。上方的主字体决定终端网格并优先绘制其覆盖的字形；遇到缺失字符时，Runner 按顺序尝试你的回退字体，最后回退到系统默认字体（内置的 JetBrains Mono 仍会覆盖缺失的 Nerd Font 与 Powerline 图标）。更改立即应用于已打开的终端，不影响 Runner 界面或文件查看器；不可用的已保存字体会标为 **未安装（Not installed）** 并自动跳过。

**光标闪烁（Blink cursor）** 默认关闭，开启后获得焦点的终端光标会闪烁（自行设置光标样式的程序仍由程序本身决定）。**回滚行数（Scrollback）** 为每个终端保留约 1,000、5,000、10,000（默认）、25,000 或 50,000 行历史；行数越多，每个打开的会话占用内存越多。**选中即复制（Copy on select）** 默认关闭，开启后鼠标选区完成即自动复制到剪贴板并保留选区。复制终端选区时会拼接软折行而不额外换行，并将制表位展开为空格。

在 macOS 上， **键盘（Keyboard）** 分组中的 **将 Option 用作 Meta 键（Option as Meta key）** 控制 Option 是发送 Shell 快捷键还是输入键盘布局的字符。默认的 **自动（Automatic）** 在 U.S.、U.S. International 和 ABC 布局中使用 Meta，在其他布局中输入字符。可选择 **左右 Option 键（Both Option keys）** 、 **仅左 Option 键（Left Option only）** 、 **仅右 Option 键（Right Option only）** 或 **关闭（Off）** 覆盖默认行为。布局切换从下一次按键生效。

## 文件链接

**设置 → 通用 → 文件链接（Settings → General → File links）** 控制在终端中 ⌘ 点击（Windows 和 Linux 上为 Ctrl 点击）文件路径时的打开位置。**打开文件链接于（Open file links in）** 可在 **Runner 预览（Runner preview）** （默认值，从旧版本升级后亦默认如此）与 **编辑器（Editor）** 之间切换。只要 **设置 → 窗格 → 文件** 中的 **文件树** 处于开启状态，**Runner 预览** 就会在本地实时聊天与终端的同级 **文件** 窗格（或任务的右侧边栏）中打开点击的路径。当 **启用文件** 或 **文件树** 关闭时，文件链接会在各处改用所选编辑器打开，该行也会显示指向 **设置 → 窗格 → 文件** 的提示；⌘ 点击不会自动重新开启已关闭的设置。

**编辑器（Editor）** 在 Zed、VS Code、Cursor 与 **默认应用（Default app）** 中选择外部应用；PATH 中未找到命令的编辑器仍会列出但不可选择并附带提示。此选项与文件阅读器的 **打开方式（Open in）** 共享，修改任意一处都会同步更新另一处，升级时也会保留你此前在 **打开方式** 中选择的编辑器。HTML 文件在默认浏览器中打开，无法预览的二进制文件无论选择了哪个编辑器都会用 **默认应用** 打开。见[阅读文件](chats-and-windows.md#阅读文件)。
