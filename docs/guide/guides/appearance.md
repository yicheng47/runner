# Appearance

Choose how Runner follows light and dark mode, then pick a theme for each mode: a theme sets the app and terminal colours together. Text size and window material have their own controls.

## Display language

Open **Settings → General** and use the **Language** dropdown to choose **System**, **English**, or **简体中文**. Changes apply immediately to all open Runner windows, including menus and search labels. Drafts, terminal contents and running sessions are preserved. Runner remembers your choice after relaunch.

**System** is the default for new and existing settings. It follows the first preferred operating-system UI language: Chinese resolves to Simplified Chinese; other or unavailable languages resolve to English. Runner checks this at startup, when you select System, and when a window becomes active. System appears as **跟随系统** in Chinese; the two explicit choices retain their own language names.

The setting covers Runner's interface and date displays. Agent output, user-authored names and prompts, backend error details, CLI output and documentation keep their original text. Native operating-system dialogs follow the operating system's language.

## Themes

Open **Settings → Appearance**. **Mode** (**Auto**, **Light**, or **Dark**) follows the system or always uses light or dark mode. Below it, **Light mode theme** shows six theme cards and **Dark mode theme** shows six — picking a card sets the sidebars, panels, controls and terminal grid together, and an **Active now** badge marks whichever mode is active:

- **Light mode theme** ("Used while Runner is light"): Runner Light, Catppuccin Latte, Rosé Pine Dawn, Tokyo Night Day, Gruvbox Light and Solarized Light. Runner Light pairs cool gray non-terminal surfaces with Rosé Pine Dawn’s cream terminal ground, blending session pane headers seamlessly into the terminal.
- **Dark mode theme** ("Used while Runner is dark"): Runner, Catppuccin Mocha, Rosé Pine Moon, Tokyo Night, Gruvbox Dark and Solarized Dark. Every dark theme elevates workspace islands over a darker sidebar shell.

Runner remembers a theme for each mode. Open terminals update immediately, and Claude Code follows light and dark mode changes. On macOS and Linux, Codex CLI 0.175.0 or later also updates the composer and submitted prompts as you switch or preview themes, even within the same mode.

Some agents, including Codex on Windows and older Codex versions, choose their colors at startup. If a chat's colors no longer match, stop and resume it. This can happen in **Auto** mode if the system appearance changed while Runner was closed, since chats resume with the last terminal palette Runner used. Terminals on another computer use that computer's terminal palette. See [Remote control](remote-access.md#switch-computers).

## Window material

On macOS, **Window material** offers **Glass** and **Solid**. Glass adds depth to the left sidebar and window chrome. Runner respects macOS **Reduce Transparency**, which makes Glass use the solid appearance.

Windows uses Solid and does not show the macOS material selector.

## Size and terminal text

**Settings → General → App zoom** scales the application controls. Use **⌘+** / **Ctrl++** to zoom in, **⌘−** / **Ctrl+−** to zoom out, and **⌘0** / **Ctrl+0** to reset.

The terminal canvas has a separate text size. Open **Settings → Terminal**, grouped into **Text**, **Cursor**, **Keyboard** (macOS only), and **Scrollback & selection**; terminal colors follow the theme chosen in Appearance. **Font size** adjusts terminal text size, and **Line height** adjusts row spacing; open terminals reflow and update the shell's row count immediately. The searchable **Font family** list groups JetBrains Mono under **Bundled** and the monospace fonts on your computer under **Installed**. A missing saved font is marked **Not installed** and uses JetBrains Mono until you reinstall it or choose another font. Font changes apply to open terminals. If the left sidebar is comfortable but the agent text is too small, change the terminal font size instead of app zoom.

Below **Font family**, **Fallback fonts** lets you build an ordered list of up to 8 fallback families using **Add font**. Drag chips to change priority, or click a chip's remove button to drop it. The primary font sets the terminal grid and renders every glyph it covers; for missing characters, Runner tries your fallback fonts in order before falling back to system defaults (bundled JetBrains Mono still covers missing Nerd Font and Powerline icons). Changes apply immediately to open terminals without affecting Runner's interface or the Files viewer, and unavailable saved fonts are marked **Not installed** and skipped cleanly.

**Blink cursor**, off by default, blinks the cursor of the focused terminal unless the running program sets its own cursor style. **Scrollback** keeps about 1,000, 5,000, 10,000 (default), 25,000, or 50,000 lines above the screen in each terminal; more lines use more memory per open session. **Copy on select**, off by default, copies highlighted terminal text to the clipboard automatically while leaving the selection active. Copying joins soft-wrapped lines without adding line breaks and expands tab stops to spaces.

On macOS, the **Keyboard** section's **Option as Meta key** controls whether Option sends shell shortcuts or types your keyboard layout's characters. **Automatic**, the default, uses Meta on U.S., U.S. International and ABC layouts and types characters on other layouts. Choose **Both Option keys**, **Left Option only**, **Right Option only** or **Off** to override it. A layout switch takes effect on the next keypress.

## File links

**Settings → General → File links** sets where ⌘-click (Ctrl-click on Windows and Linux) on a file path in a terminal opens it. **Open file links in** switches between **Runner preview** (the default, including when upgrading from earlier versions) and **Editor**. Whenever **File tree** is enabled in **Settings → Panes → Files**, **Runner preview** opens clicked paths in a peer **Files** pane on live local tabs and in the right sidebar inside a mission. When **Enable Files** or **File tree** is turned off, file links fall back to the chosen editor everywhere and the row displays a note pointing back to **Settings → Panes → Files**; ⌘-click never turns a disabled setting back on.

**Editor** chooses the external app among Zed, VS Code, Cursor and **Default app**; any editor whose command is not on your PATH stays listed as unavailable with a hint. This choice is shared with the file viewer's **Open in** control, so changing either updates the other and preserves any editor you already picked before upgrading. HTML files open in your default browser, and binary files the preview cannot show open in their **Default app** regardless of the chosen editor. See [Read a file](chats-and-windows.md#read-a-file).
