# Keyboard Shortcuts

These are handled by the `oxidite` app before anything is sent to the shell.
The source of truth is `match_shortcut` in `crates/oxidite-app/src/input.rs`.
Plain `Ctrl` combinations such as `Ctrl+C`, `Ctrl+D`, `Ctrl+K`, and `Ctrl+W`
go to the shell.

| Shortcut | Action |
|---|---|
| `Ctrl+Shift+T` | New tab |
| `Ctrl+Shift+N` or `Alt+Shift+N` | Open the new session dialog |
| `Ctrl+Shift+W` | Close the focused pane |
| `Ctrl+Alt+1` to `Ctrl+Alt+9` | Open shell profile 1 to 9 |
| `Ctrl+Shift+D` or `Alt+Shift+D` | Split the pane to the right |
| `Ctrl+Shift+E` or `Alt+Shift+S` | Split the pane downward |
| `Ctrl+Shift+Enter` | Focus the next pane |
| `Ctrl+Shift+Z` or `Alt+Shift+Z` | Zoom the focused pane |
| `Ctrl+Shift+L` | Switch a single pane between Blocks and raw terminal (split panes keep the composer) |
| `Ctrl+Shift+I` | Type into all panes of the tab |
| `Ctrl+Shift+B` | Toggle the sidebar |
| `Ctrl+Shift+G` | Toggle the Git panel |
| `Ctrl+Shift+P` (`Cmd+K` on macOS) | Command palette |
| `Ctrl+Shift+F` | Find in scrollback |
| `Ctrl+Shift+C` / `Ctrl+Shift+V` | Copy / paste |
| `Ctrl+,` | Settings |
| `Ctrl+=` / `Ctrl+-` / `Ctrl+0` | Zoom in / out / reset |
| `Shift+PageUp` / `Shift+PageDown` | Scroll history |
| `Alt+Shift+/` | Help |
