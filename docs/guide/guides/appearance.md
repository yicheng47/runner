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

Some agents, including Codex on Windows and older Codex versions, choose their colors at startup. If a chat’s colors no longer match, stop and resume it. This can happen in **Auto** mode if the system appearance changed while Runner was closed, since chats resume with the last terminal palette Runner used. Terminals on another computer use that computer’s terminal palette. See [Remote access](remote-access.md#pair-and-open-another-computer-in-the-app).

## Window material

On macOS, **Window material** offers **Glass** and **Solid**. Glass adds depth to the left sidebar and window chrome. Runner respects macOS **Reduce Transparency**, which makes Glass use the solid appearance.

Windows uses Solid and does not show the macOS material selector.

## Panel corners

**Settings → Appearance → Panel corner radius** sets the corner radius of the main panels — the conversation, settings and sidebar panels — in steps of 0, 4, 8, 10 (the default), 12 or 16 px. Choose **0 px** for square corners. The change applies immediately to all open windows and is remembered after relaunch. Smaller controls such as buttons and inputs keep their own rounding.

## Size and terminal text

**Settings → General → App zoom** scales the application controls. Use **⌘+** / **Ctrl++** to zoom in, **⌘−** / **Ctrl+−** to zoom out, and **⌘0** / **Ctrl+0** to reset.

The terminal canvas has a separate text size. Open **Settings → Terminal**, grouped into **Text**, **Cursor**, **Keyboard** (macOS only) and **Scrollback & selection**; terminal colours follow the theme chosen in Appearance. **Font size** runs from 8 to 32 px, and **Line height** sets row spacing from 1.0 to 1.6 times the font size; open terminals lay out again and the shell's row count follows. The searchable **Font family** list groups JetBrains Mono under **Bundled** and the monospace fonts on your computer under **Installed**. A missing saved font is marked **Not installed** and uses JetBrains Mono until you reinstall it or choose another font. Font changes apply to open terminals. If the left sidebar is comfortable but the agent text is too small, change the terminal font size instead of app zoom.

Below **Font family**, **Fallback fonts** lets you build an ordered list of up to 8 fallback families using the searchable **Add font** popover, which lists supported installed fonts (including proportional typefaces) under **Installed** while excluding the active primary and families already in your list. Drag the numbered chips to change priority, or click a chip's remove button to drop it; when the list holds 7 or 8 fonts, Runner shows the first 6 by default with a **+N more** toggle (**Show less** when expanded) and expands automatically when you add a 7th or 8th font or start dragging. The primary font above still determines the terminal grid and wins for every glyph it covers; for ordinary text the primary lacks, Runner tries your fallback fonts in numbered order and then the platform defaults across all scripts, while an empty list uses system defaults directly. Bundled JetBrains Mono remains the default primary and the substitute when a saved primary font is unavailable, and its automatic fallback role for custom primary fonts is reserved for missing Nerd Font and Powerline icons rather than ordinary text. Adding, reordering or removing fallback fonts updates open terminals and settings across windows immediately and affects terminal cells only, leaving Runner's interface and the Files viewer unchanged. On macOS, explicit PingFang families are excluded from the picker to avoid CoreText cascade face collisions, and on macOS and Windows Runner's bundled in-memory Inter interface font is excluded so every listed family resolves in the platform cascade. If a saved fallback font is unavailable, Runner keeps its chip marked **Not installed** and skips it when rendering without blocking later fonts until you reinstall or remove it.

**Blink cursor**, off by default, blinks the cursor of the focused terminal; a program that sets its own cursor style still decides for itself. **Scrollback** keeps about 1,000, 5,000, 10,000 (the default), 25,000 or 50,000 lines above the screen in every terminal; history is retained and pruned in whole memory pages, so the actual retained line count can slightly exceed the chosen limit. More lines use more memory in every open session, and lowering it drops the oldest lines of open terminals. **Copy on select**, off by default, copies text to the clipboard as soon as you finish selecting it with the mouse, the same text ⌘C or Ctrl+C would copy, and leaves the selection in place. Copying a terminal selection joins soft-wrapped lines without adding line breaks and expands tab stops to spaces.

On macOS, the **Keyboard** section's **Option as Meta key** controls whether Option sends shell shortcuts or types your keyboard layout's characters. **Automatic**, the default, uses Meta on U.S., U.S. International and ABC layouts and types characters on other layouts. Choose **Both Option keys**, **Left Option only**, **Right Option only** or **Off** to override it. A layout switch takes effect on the next keypress.

## File links

**Settings → General → File links** sets where ⌘-click (Ctrl-click on Windows and Linux) on a file path in a terminal opens it. **Open file links in** switches between **Runner preview** (the default, including when upgrading from earlier versions) and **Editor**. When **Runner preview** is chosen while **Show the right sidebar** or **Files** is turned off in **Settings → Right sidebar**, file links open in the chosen editor instead and the row displays a note pointing back to **Right sidebar → Panel**; ⌘-click never turns the right sidebar back on.

**Editor** chooses the external app among Zed, VS Code, Cursor and **Default app**; any editor whose command is not on your PATH stays listed as unavailable with a hint. This choice is shared with the file viewer's **Open in** control, so changing either updates the other and preserves any editor you already picked before upgrading. HTML files open in your default browser, and binary files the preview cannot show open in their **Default app** regardless of the chosen editor. See [Read a file in the right sidebar](chats-and-windows.md#read-a-file-in-the-right-sidebar).
