# Editing files, external tools and GitHub

## Editor and previews

Open a file from the Files rail, then press **Edit**. Markdown, CSV and TSV have previews;
images preview in the viewer; audio and video open in the system player (up to 10 MiB).
HTML is shown as source. A save is refused if the file changed on the gateway since it was
opened. Files over 2 MiB, or not valid UTF-8, are read-only.

The editor works on the **gateway's** filesystem, including a remote gateway. It does not
reach files on hosts you are connected to through an SSH pane.

## As your shell's editor

Copy `scripts/oxidite-edit` to the gateway host (POSIX shells), then:

    export EDITOR=/path/to/oxidite-edit

The script asks the desktop app to open the file and waits until you close the editor. Any
program's output can send that request, so an editor you did not ask for may appear; nothing
is written to the file unless you press Save.

## Neovim, VS Code, OpenCode

The logo buttons open a new tab on the gateway running `nvim`, `code` or `opencode`. The tool
must be installed there.

## GitHub

The Changes dock shows the branch's pull request and open issues, and can create a pull
request. It uses the GitHub CLI: install `gh` on the gateway host and run `gh auth login`.
Push the branch before creating a pull request.
