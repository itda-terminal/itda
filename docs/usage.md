# Itda user guide

[Back to the README](../README.md)

## Included behavior

- Discover SSH aliases, including `Include` files; add, edit and remove saved connections. Saved hosts remain in `$XDG_CONFIG_HOME/ssh-deck/hosts.json` (default: `~/.config/ssh-deck/hosts.json`), so existing connections are preserved. SSH configuration files are not modified.
- Authenticate using OpenSSH in the embedded terminal. Nested terminal splits reuse the authenticated control connection; each split runs an independent shell. Maximize, restore, resize and close panes.
- Terminator colors and system monospace font; compact light interface and native GTK window controls. Opening a host hides the connections sidebar. Remote file browsing stays in the Files & Preview tab.
- NVIDIA GPU model, utilization, VRAM and compute mode in the active workspace's header. Detail popover and five-second polling. Low load does not verify CUDA permission or scheduler availability.
- Remote SFTP browsing, hidden files, images, video playback with seeking, read-only text with source-line highlighting, and a close-preview button.
- Download any regular file with progress, cancellation and atomic replacement. A failed transfer preserves an existing destination file.
- Upload local files with **Upload…** or drag and drop into **Files & Preview**. Multiple files share one transfer with progress, cancellation and overwrite confirmation.
- Click terminal file references, OSC 8 file hyperlinks and Codex Markdown links to open a resizable preview **beside the terminal**, without changing tabs or replacing terminal panes. Its parent folder is loaded in the file browser in the background. Relative paths use OSC 7, or ask for a remote base folder. Drag selection, double-click selection and Shift-click remain available.
- Click a loopback HTTP(S) URL to forward its remote port over the existing SSH connection and open it in your local browser. Manage forwarded ports with **Ports**: enter a port or full URL, reopen, copy the local URL, or stop forwarding. Viser, Jupyter and TensorBoard can use this workflow.
- Run Codex button: types `codex` and Enter into the active terminal. Use it at a shell prompt. Codex must already be installed on the remote machine.

If an MP4 reports a missing GStreamer plugin, install the codecs on the **local computer running Itda**. Preview files are downloaded and decoded locally; installing codecs on the SSH server does not fix local playback. MP4 is a container, so its required decoder depends on the video/audio streams inside it. On Ubuntu / Debian, the recommended H.264/AAC playback packages are:

```bash
sudo apt update
sudo apt install gstreamer1.0-libav gstreamer1.0-plugins-bad
cd itda
./run.sh
```

Close the existing app before restarting, then reopen the video. This fixes missing installed plugins for the existing binary without a Rust rebuild. `libav` supplies software decoders; `plugins-bad` supplies additional parsers such as `h264parse`. For read-only codec diagnostics, use `gst-inspect-1.0 gtksink`, `gst-inspect-1.0 h264parse`, `gst-inspect-1.0 avdec_h264`, and `gst-inspect-1.0 avdec_aac` (install `gstreamer1.0-tools` if needed).

The preview panel is shared by the Terminal and Files & Preview views. It starts hidden, opens on the right when a file is opened, and remembers its divider width within the workspace. Close it with **×** to stop playback, cancel pending preview loading, remove the temporary preview cache, and return the full width to the terminal or file browser. Ordinary downloads continue. Switching between Terminal and Files keeps a visible video playing; switching workspaces pauses it.

In **Files & Preview**, click **Type** to sort files by extension, or **Modified** to see the most recently modified files first. Dates use your computer's local time. Click the same heading again to reverse the order or **Name** to return to alphabetical order. Folders stay at the top. The workspace keeps your sort order when you refresh or open another folder.

## Download a remote file

1. Open a file from a terminal link or double-click it in **Files & Preview**.
2. Click the blue **Download** button directly below the preview's filename. The download icon and **Save to this computer** hint identify the remote-to-local action.
3. Choose a local folder and filename, then click **Download** in the dialog. Existing files require overwrite confirmation.

To download without opening a preview, select a file in **Files & Preview** and use **Download** in the transfer row above the file list. This button acts on the selected row; the preview's button always acts on the previewed file, even when another row is selected. File types without an inline preview can still be downloaded.

During a transfer, both Download buttons are disabled and **Cancel** appears. The progress bar and filename remain visible while you browse other files; completion shows **Saved to** and the destination. Hover over truncated transfer text to read it in full. Transfers are atomic: a failed or cancelled download preserves an existing destination file. Closing the preview does not cancel a download; its progress and Cancel button remain available in **Files & Preview**.

Download is disabled when disconnected or when no regular file is selected. Folder downloads are not supported.

## Upload local files

1. Connect and authenticate in the terminal, then open **Files & Preview** (`Ctrl+Shift+F`).
2. Open the destination folder using the remote path field. For example, enter `~/outputs` and press Enter.
3. Drag files from your local file manager onto the remote file list, or click **Upload…** and select one or more files. The transfer row identifies the target host and folder.

Files are copied; local originals remain in place. The upload uses the workspace's authenticated SSH connection. The destination is fixed when you choose or drop the files, so browsing another folder during a transfer does not redirect it. Drops target the currently open folder, including when the pointer is over a subfolder row. Upload drops are supported in **Files & Preview**, not in the terminal.

If selected filenames already exist, a **Replace existing files?** dialog lists the conflicts before any upload starts. **Cancel** cancels the entire selection. **Replace** authorizes replacement of the listed files only. A new collision that appears during a transfer stops that file instead of overwriting it without confirmation. Folder uploads, replacement of remote folders or symbolic links, and selections with duplicate destination filenames are rejected.

Uploads and downloads share the progress bar and **Cancel** action; only one transfer runs per workspace. The status shows the current filename, its byte progress, and its position in the selection. Cancelling stops the remaining files; files already uploaded remain on the server. Completion or failure reports how many files finished and the destination folder. The current folder refreshes after the transfer if you are still viewing it.

Each file is written to a temporary file in the destination folder and published by renaming it after the content is complete. Until publication, an existing destination remains intact. Replacement requires the server's `posix-rename@openssh.com` extension; if unavailable, rename the local file before uploading. New files keep their local permission bits; replacements keep the destination's permission bits. Cleanup is attempted after a failure or cancellation. If a disconnection prevents cleanup, the error shows the possible temporary path. A lost reply during final publication reports that completion could not be confirmed, so check the destination before retrying.

## Preview sizing

**Double-click an image or video** to expand the preview to a width calculated from its display aspect ratio and the available height. A strip of the terminal remains visible, and the media retains its aspect ratio. Double-click again to restore the normal split width (420 pixels initially, or the width you set by dragging the divider). The expand/restore icon in the preview header does the same thing. Playback position, pause state, and terminal sessions are preserved. While expanded, resizing the application refits the preview; closing it or opening another file restores the normal size. Portrait media that already fills the available height may not become larger. Images can scale above their original size in expanded mode; normal mode fits them within the panel without upscaling.

Folder links load their contents in Files & Preview and show a notice in the side panel; they also leave the current tab unchanged.

## Remote web visualization

1. Connect to a host and start Viser in that workspace's terminal as usual.
2. Click the URL printed by Viser, for example `http://localhost:8080` or `http://0.0.0.0:8080`. Right-click → **Forward port and open in browser** also works. Use the actual port printed by the server, which may differ from the requested port.
3. Itda allocates an available local port and opens your desktop's default browser at `http://127.0.0.1:<allocated-port>/`. The port number is shown in **Ports**. URL paths, query strings (including Jupyter tokens), and fragments are preserved.
4. If there is no clickable URL, open **Ports**, enter `8080` or the full loopback URL, and press **Open**. **Copy URL** is also available if automatic browser launch is unavailable.

Forwarding uses the authenticated workspace's OpenSSH control connection, including its existing jump-host route. No additional authentication or remote helper installation is required. Reopening the same remote endpoint reuses its local port; different workspaces and endpoints receive independent ports. Application-managed listeners bind only to `127.0.0.1` on your local computer. HTTP and WebSocket traffic both pass through the TCP tunnel. The visualization runs in the external local browser, not in the file preview panel.

Recognized hosts are `localhost`, `127.0.0.1`, `0.0.0.0`, `[::1]`, and `[::]`. IPv4 wildcard and localhost URLs target remote `127.0.0.1`; IPv6 wildcard URLs target remote `::1`. Other hosts and URI schemes are excluded. Plain port numbers use HTTP. HTTPS retains certificate validation; the certificate must be valid for the rewritten loopback URL. Apps that redirect to a fixed remote URL or hardcode their WebSocket origin may need their own base-URL configuration.

**Stop** removes the listener for new connections. An existing HTTP keep-alive or WebSocket connection can continue until the browser tab closes. Closing the workspace closes its SSH master and the remaining forwarded connections. A failed cleanup stays visible as **Cleanup pending** so it can be retried or resolved by closing the workspace. Closing the Ports popover or switching workspace tabs does not stop forwarding.

The SSH server must allow TCP forwarding, and the web server must be reachable on the connected host's loopback interface. A Viser process inside a container or a second SSH hop needs its port exposed to that host first. Forward setup confirms the local listener, not application readiness: if the browser reports a connection failure, check the remote program and its actual port. The app does not open a new unauthenticated SSH connection when the existing master is unavailable.

| Action | Shortcut |
| --- | --- |
| Split left / right | Ctrl+Shift+E |
| Split top / bottom | Ctrl+Shift+O |
| Maximize / restore pane | Ctrl+Shift+X (Z also works) |
| Close pane | Ctrl+Shift+W |
| Next / previous pane | Ctrl+Tab / Ctrl+Shift+Tab |
| Toggle Terminal / Files & Preview | Ctrl+Shift+F |
| New workspace for the same host | Ctrl+Shift+T |
| Toggle connections | Ctrl+Shift+B |
| Refresh files | F5 |
| Fullscreen | F11 |
| Copy / paste | Ctrl+Shift+C / Ctrl+Shift+V |
| Font zoom / reset | Ctrl++ / Ctrl+- / Ctrl+0 |

Remote filenames are SFTP protocol strings, never shell commands. Each background operation has cancellation and bounded I/O waits. Preview generations discard late results after a new selection or close. Widget reparenting preserves VTE terminals and their PTYs. Closing a workspace cancels work, stops playback and closes its OpenSSH master.

Preview limits: images 32 MiB / 80 megapixels, videos 512 MiB, text 2 MiB. Previews download the whole file before displaying it. GIFs are static. HTML, SVG and notebooks display as source text. These preview limits do not limit uploads or ordinary downloads. Unsupported preview types remain downloadable. AMD/Intel telemetry, remote editing, directory transfers and session restoration are outside the current scope.
