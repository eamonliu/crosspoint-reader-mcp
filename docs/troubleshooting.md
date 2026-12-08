# Troubleshooting

## The reader does not appear

1. Leave the reader on **File Transfer → Join a Network** and put the computer on the same local network. Open the address shown on the reader in a browser on the computer to check whether its File Transfer page is reachable.
2. On macOS, check **System Settings → Privacy & Security → Local Network** for both CrossPoint MCP and the AI client.
3. Choose **Find reader** in the tray. If the tray icon is hard to reach, open the already-running application from Applications or Start and choose **Find reader** in the dialog.
4. If the browser connects but discovery fails, copy the displayed IPv4 address or `IPv4:port` and choose **Settings → Reader address → Use address from clipboard**. Copy the updated client configuration and reload the MCP server. For a server running without the tray, set `CROSSPIONT_WIFI_ADDRESS` in the client configuration.
5. To return to automatic discovery, choose **Settings → Reader address → Use automatic discovery** and remove any fixed address from the client configuration before reloading.

Discovery uses IPv4 mDNS for `crosspoint.local` and UDP discovery on port 8134. The server checks the HTTP status endpoint before accepting a candidate. The tray can show the last reader name and last-seen time for up to 24 hours, including across restarts. Run a fresh check to confirm the reader is reachable now.

## The client does not appear in the tray

- Confirm the client runs the local MCP executable and completes its handshake. In VS Code, use a local session.
- Check that the client uses the current executable path and the generated `CROSSPIONT_DESKTOP_STATUS_DIR`. Reload the MCP server after editing these settings. [Client setup](getting-started.md#connect-an-mcp-client).
- If the tray cannot start the bundled executable on macOS, open the installed app from Applications before copying its configuration.

## A tool or setting is unavailable

Call `epaper_get_capabilities` against the connected reader. Check firmware compatibility, the reported identity, and whether an export directory is configured for the requested tool. On CrossInk, enable **Show Hidden Files** when reading data or finding the dictionary root. [Firmware and hardware compatibility](mcp-tools.md#firmware-and-hardware-compatibility).

For a rejected UI font, compare `uiFontFamilyName` with the exact installed name returned by `epaper_list_fonts`. Check whether the reader supports the font format and follow the [UI font workflow](workflows.md#reading-and-ui-fonts).

## A write needs verification

If the tray shows **Write result needs verification** or a tool returns `state: "unknown"`, choose **Copy verification prompt** and paste it into the chat that started the operation. Use read-only checks on the target before trying the write again. File size alone is insufficient to verify a transfer.

For a pending confirmation, open the original chat and review the preview. If a library plan expired or the session restarted, request a new preview and confirm it there.

## A local file is rejected

Use an absolute input path within an authorized upload directory. For exports, verify that the configured export directory exists and choose a filename that is still available. [Local folders and configuration](getting-started.md#local-folders-and-configuration).

## Collect diagnostics

Choose **Settings → Copy diagnostics** in the tray. Include the app version, OS and architecture, reader model and firmware, the action you tried, and any tool error code when reporting an issue.
