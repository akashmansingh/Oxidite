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
program's output can send that request, so the app first shows the full path and asks. **Open**
starts editing; **Deny** sends Ctrl+C to that pane.

## Neovim, VS Code, OpenCode

The logo buttons open a new tab on the gateway running `nvim`, `code` or `opencode`. The tool
must be installed there. The file name is quoted for the gateway shell; a name that shell cannot
take safely is refused with a message. The same applies when inserting a path or attachment.

## GitHub

The Changes dock shows the branch's pull request and open issues, and can create a pull
request. It uses the GitHub CLI: install `gh` on the gateway host and run `gh auth login`.
Push the branch before creating a pull request.
