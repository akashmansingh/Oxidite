# Color schemes, key bindings and smart tabs

## Color schemes

`oxidite-theme` ships two MIT collections as one-line-per-scheme text files. Base16 schemes are
mapped to ANSI with the `base16-shell` layout. The desktop derives its interface colors from
each terminal palette; the 12 built-ins keep their hand-tuned chrome. Your own Base16 YAML
files in `<data dir>/themes/` load at launch.

## Key bindings

Preferences store only the bindings that differ from the defaults. A sequence may not start
with a bare typing key. While one is unfinished, a non-matching key is dropped, as in tmux,
and the wait ends after a configurable timeout.

## Smart tabs

A command counts as finished on `OSC 133 ; D` after `OSC 133 ; C`. Shells without that
integration rely on the gateway's foreground process, polled about every 2 seconds.

Limits:

- Without OSC 133, a command shorter than the poll interval is not noticed.
- Outside Linux the foreground process is the most recently listed descendant, which may be a
  background job.
- Remote (SSH, Telnet) panes report no process name; completion there needs OSC 133.
- Notifications use `notify-send`, `osascript` or PowerShell. If the tool is missing or fails,
  only the tab badge appears.
