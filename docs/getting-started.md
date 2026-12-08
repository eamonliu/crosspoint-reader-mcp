# Getting started

CrossPoint MCP connects to the reader's **File Transfer** service over Wi-Fi. A local MCP client starts the server over standard input and output (stdio).

## Install the desktop app

Download the installer for your computer from [GitHub Releases](https://github.com/eamonliu/crosspoint-reader-mcp/releases). The desktop app includes the MCP executable.

| Platform | Installation |
| --- | --- |
| macOS Intel or Apple Silicon | Open the matching DMG, drag **CrossPoint MCP** into Applications, and open it from there. |
| Windows x64 or ARM64 | Run the matching current-user installer and open **CrossPoint MCP** from Start. |

Check the release notes for the signing status of preview builds. The desktop installers run without a separate Rust or Node.js installation.

The tray defaults to English. Choose **Settings → Language** to switch to 简体中文, Français, Deutsch, Italiano, Español, 日本語, or 한국어. The app saves the selection for the next launch.

## Connect the reader

1. Connect the computer and reader to the same local network.
2. On the reader, open **File Transfer → Join a Network** and leave that screen open.
3. In the tray, choose **Find reader**. If several readers are found, [connect an MCP client](#connect-an-mcp-client), then paste the selection prompt into the AI chat and choose your reader.

If the reader does not appear, follow [Reader discovery troubleshooting](troubleshooting.md#the-reader-does-not-appear).

## Connect an MCP client

In the tray, choose **Connect AI tools → Copy client configuration**, then select your client.

| Client | Where to add the copied entry |
| --- | --- |
| Claude Desktop | Open the local MCP configuration from Developer settings and merge the `crosspoint-reader-mcp` entry under `mcpServers`. |
| VS Code | Run **MCP: Open User Configuration** and merge the entry under `servers`. Use a local session so the executable runs on this computer. |
| Other local stdio clients | Enter the copied executable and environment variables. Leave the argument list empty. |

Reload the MCP server in the client. The tray counts sessions that completed the MCP handshake and have desktop status enabled. [Troubleshoot the client connection](troubleshooting.md#the-client-does-not-appear-in-the-tray).

## Run without the tray

You can point a local MCP client directly at the executable included in the desktop installation. To compile it yourself on macOS or Linux, install Rust 1.89 or newer and a native C toolchain for bundled FreeType. On macOS, install Xcode Command Line Tools. On Windows, use the [desktop packaging script](development.md#windows-build-prerequisites) to build the bundled executable from source.

On macOS or Linux, run these commands from the repository root.

```sh
cargo build --release --locked
mkdir -p mcp-files/uploads mcp-files/exports
```

1. Copy the [example MCP configuration](../mcp.example.json). Set `command` to the absolute path of the MCP executable and replace the example paths in `env` with your local directories. Create the upload and export directories if needed. A POSIX source build puts the binary in `target/release`. On Windows the executable ends in `.exe`.
2. Add the entry to your local MCP client and start the server.
3. Put the reader in File Transfer mode, then call `epaper_discover_devices`. If several readers are found, pass the intended reader's `device_id` to `epaper_select_device`.

For book uploads, font building, and sleep images, provide an absolute file path within an authorized upload directory.

## Local folders and configuration

The tray uses the following roots for its preferences, uploads, exports, and runtime state. It uses the original directory name for compatibility with earlier installations.

| Platform | Tray data root |
| --- | --- |
| macOS | `~/Library/Application Support/CrossPoint Reader` |
| Windows | `%LOCALAPPDATA%\CrossPoint Reader` |

The tray's **Folders** menu opens the `uploads` and `exports` directories. When adding tray status to an existing MCP configuration, update the executable path if needed and add `CROSSPIONT_DESKTOP_STATUS_DIR` from the generated configuration. Keep your existing upload and export roots, device address, and explicit `CROSSPIONT_STATE_DIR`. The tray's own folders and manual check follow its desktop preferences.

| Environment variable | Purpose |
| --- | --- |
| `CROSSPIONT_TRANSPORT` | Optional. Set to `wifi` if specified. |
| `CROSSPIONT_UPLOAD_ROOTS` | Absolute directories from which the server may read local files. Separate multiple paths with `:` on macOS and Linux or `;` on Windows. |
| `CROSSPIONT_EXPORT_ROOT` | Absolute path to an existing directory for local exports. |
| `CROSSPIONT_STATE_DIR` | Absolute directory for reader selection, aliases, reading profiles, and system settings backup records. Defaults to `.crosspoint-reader-mcp` in the user's home directory. |
| `CROSSPIONT_DESKTOP_STATUS_DIR` | Optional private runtime directory from the tray configuration. Set it on clients whose sessions should appear in the tray. |
| `CROSSPIONT_WIFI_ADDRESS` | Optional fixed IPv4 address or `IPv4:port`. The server still checks the reader's identity and saved selection. |

The server also accepts the original `CPLINK_*` environment variable names.

## Upgrade or uninstall

Finish active operations, disconnect the MCP server in each AI client, and exit the tray before upgrading. Install the new package in the existing location.

When replacing an installation named **CrossPoint Reader**, disable its login launch and remove the old app first. Install **CrossPoint MCP**, then copy the updated executable path from the tray if the path changed.

To uninstall, disable login launch, remove the MCP entry from each client, and remove the app from Applications or via Windows Installed Apps. Desktop data folders, reader archives, and settings backups remain available.

[Device workflows](workflows.md) · [MCP tool reference](mcp-tools.md) · [Troubleshooting](troubleshooting.md)
