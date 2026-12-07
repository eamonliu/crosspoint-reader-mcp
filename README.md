# CrossPoint MCP

Manage readers running CrossPoint firmware over Wi-Fi with MCP. The server communicates with MCP clients over standard input and output. It uses the reader's built-in **File Transfer** service to access the SD card and public settings.

## Desktop tray

Download the installer for your platform from GitHub Releases. On macOS, choose the Apple Silicon or Intel DMG and drag **CrossPoint MCP** into Applications before opening it. On Windows, choose the x64 or ARM64 current-user setup and run it and open **CrossPoint MCP** from Start. The tray application ships with a separate MCP executable. Installed users need neither Rust nor Node.js. [GitHub Releases](https://github.com/eamonliu/crosspoint-reader-mcp/releases)

The tray defaults to English. Choose a language under **Settings → Language**. Options include English, 简体中文, Français, Deutsch, Italiano, Español, 日本語, and 한국어. The change applies immediately and is saved for the next launch.

If the tray icon is hard to reach, open the already-running CrossPoint MCP again from Applications or Start, then select **Find reader** in the dialog. A past check retains the reader name and the last-seen time for up to 24 hours, including across tray restarts.

1. Open **Connect AI tools → Copy client configuration** in the tray. For Claude Desktop, open the local MCP configuration from Developer settings and merge the `crosspoint-reader-mcp` entry under `mcpServers`. For VS Code, run **MCP: Open User Configuration** and merge the entry under `servers`. Reload the MCP server and check that the tray reports an AI session. In VS Code, use a local session so the executable runs on this computer. Other local stdio clients can enter the copied executable and environment variables with an empty argument list.
2. Connect the computer and reader to the same local network. On the reader, open **File Transfer → Join a Network** and leave it on that screen. In the tray, choose **Find reader**. If more than one reader is present, paste the selection prompt into the AI chat and select the intended device. If automatic discovery fails, copy the IPv4 address or IPv4:port shown on the reader and choose **Settings → Reader address**. Reload any AI clients with the new configuration. When switching back to automatic discovery, remove their existing `CROSSPIONT_WIFI_ADDRESS` entry. On macOS, if access was denied, check **System Settings → Privacy & Security → Local Network** for both the tray and the AI client.
3. Choose **Folders → Open book uploads folder**, put a book there, and ask your AI client to send it. If your client cannot enumerate local files, paste the book's absolute path. **Book transferred and verified** means the server read the SD card copy back and confirmed its checksum. If the tray shows **Write result needs verification**, copy the read-only verification prompt back into the original chat before retrying. Handle confirmations and expired library plans in the chat that started them.

The tray's default folders are `~/Library/Application Support/CrossPoint Reader/{uploads,exports,runtime}` on macOS and `%LOCALAPPDATA%\CrossPoint Reader\{uploads,exports,runtime}` on Windows. For an existing MCP configuration, replace only the executable path and add `CROSSPIONT_DESKTOP_STATUS_DIR` from the generated entry. Keep the existing upload and export roots, device address and any explicit `CROSSPIONT_STATE_DIR`. The tray's own folders and manual probe follow the desktop preferences. The AI count includes sessions that enabled desktop status and finished the MCP handshake.

**Upgrade and uninstall.** Finish active operations, disconnect the MCP server in each AI client and exit the tray before upgrading. Install the new package into the existing location. To uninstall, first turn off login launch if enabled, remove the `crosspoint-reader-mcp` entry from each client, then remove the app from Applications or use Windows Installed Apps. The desktop folders, reader archives and setting backups remain available. If the install path changes, copy the updated executable path from the tray.

When replacing an installation named **CrossPoint Reader**, disable its login launch and remove the old app first. Install **CrossPoint MCP**, then copy the updated MCP executable path from its tray menu. On Windows this also removes the old entry from Installed Apps.

## Quick start without the tray

1. Install Rust 1.89 or newer, a C compiler, and build tools. On macOS, use Xcode Command Line Tools. The build compiles the bundled FreeType library.
2. Build the server and create the local file directories from the project root.

   ```sh
   cargo build --release --locked
   mkdir -p mcp-files/uploads mcp-files/exports
   ```

3. Copy `mcp.example.json` and replace `/absolute/path/to/crosspoint-reader-mcp` with the absolute path to your checkout. Add the resulting server configuration to your MCP client. For uploads, font conversion, and sleep images, set `local_path` to an absolute path inside `mcp-files/uploads`. [Example MCP configuration](mcp.example.json)
4. Connect the computer and reader to the same local network. On the reader, open **File Transfer → Join a Network** and leave that screen open. Call `epaper_discover_devices`. If several readers are found, choose one with `epaper_select_device`.

## Tools

| Feature | Tools |
| --- | --- |
| Discover, select, and name readers | `epaper_discover_devices`, `epaper_select_device`, `epaper_set_device_alias` |
| Status and capabilities | `epaper_get_status`, `epaper_get_capabilities` |
| Find, upload, and download books | `epaper_list_files`, `epaper_get_file_info`, `epaper_upload_ebook`, `epaper_download_ebook` |
| Organize the library | `epaper_organize_library` previews folder creation, moves, renames, and deletions. `epaper_apply_library_plan` applies a plan after the user confirms it. |
| Settings and reading profiles | `epaper_get_settings`, `epaper_update_settings`, `epaper_reading_profile_list`, `epaper_reading_profile_save`, `epaper_reading_profile_apply` |
| Fonts | `epaper_build_font` converts TTF or OTF files to CPFONT v4 locally. `epaper_list_fonts` lists installed fonts. `epaper_install_font` installs a font and can make it active. |
| Saved reading data | `epaper_list_recent_books`, `epaper_get_reading_progress`, `epaper_list_bookmarks`, `epaper_export_clippings` |
| Reading history and statistics | `epaper_get_reading_history`, `epaper_get_reading_stats` |
| Saved vocabulary | `epaper_export_vocabulary` |
| Offline dictionary | `epaper_install_dictionary` validates and installs a StarDict bundle and can activate it on stock CrossPoint. |
| Saved networks and catalogs | `epaper_list_wifi`, `epaper_manage_wifi`, `epaper_list_opds`, `epaper_manage_opds` |
| Sleep images | `epaper_set_sleep_image` previews or installs a fixed image or a random gallery and supports cover with custom fallback. |
| Transparent sleep overlay | `epaper_set_sleep_overlay` |
| System settings file | `epaper_update_system_settings_file` |
| Firmware staging | `epaper_stage_firmware_update` |

When listing the entire SD card, follow `next_cursor` until it is `null`. Use the returned `device_path` to look up, download, or organize a book. Uploads preserve existing books and verify the uploaded copy by reading it back and comparing its SHA-256 hash. Downloads and local exports preserve existing files. If a tool returns `unknown`, check the result on the reader before trying again.

Stock CrossPoint 2.x readers use firmware and API compatibility checks for font installation, saved reading data, dictionaries, system settings, and sleep modes. Screen assets use the logical portrait size of the reported hardware. Use `panel_size` with `width` and `height` when a custom board's screen size is unknown. Run `epaper_get_capabilities` to see the tools, display size when known, and verified firmware versions for the connected reader. [CrossPoint 2.0.0 API](https://github.com/crosspoint-reader/crosspoint-reader/blob/2.0.0/docs/webserver-endpoints.md) · [CrossPoint 2.1.0 RC API](https://github.com/crosspoint-reader/crosspoint-reader/blob/ee5e25e/docs/webserver-endpoints.md) · [FreeInk SDK board profiles](https://github.com/Free-Ink/freeink-sdk/blob/ffbb9a245c6e90d502811e51fe1bf2becb452d02/libs/hardware/BoardConfig/include/BoardConfig.h)

## EPUB uploads

`epaper_upload_ebook` runs the CrossPoint File Transfer optimizer's default image workflow locally before sending an EPUB. It fits raster images within 528 × 792 pixels for X3 or 480 × 800 for X4, keeping their aspect ratio and existing size when they fit. The X4 profile is also the fallback for other reported models. The optimizer converts images to grayscale JPEG at quality 85, and updates EPUB image references and cover metadata. It keeps embedded fonts, font rules, and their publication metadata when the reader reports `embeddedFonts: true`. The original file stays on the computer. [CrossPoint File Transfer optimizer](https://github.com/crosspoint-reader/crosspoint-reader/blob/2.1.0rc/src/network/html/js/epub-optimizer.js)

Pass `"optimize_epub": false` to upload the original bytes, including embedded fonts or signatures. This option also works when the server cannot safely rewrite the archive. Other book formats follow the usual upload path. JPEG re-encoding can increase the size of some EPUBs with compact PNG images. For an optimized upload, the response includes the original file size and SHA-256 under `data.epub_optimization`. The top-level `sha256` and transfer size describe the exact file verified on the reader. [CrossPoint 2.1.0 RC release](https://github.com/crosspoint-reader/crosspoint-reader/releases/tag/2.1.0rc)

## P1 workflows

- **Reading data.** Recent books are returned in saved order. Use `check_exists: true` to check whether each book is still present. Use a book's `device_path` to read its last saved EPUB or XTC position. EPUB bookmarks and clippings return separate records. Use `limit` and `offset` to page through them. To export the current page, provide `output_name` and choose `json` or `markdown` as the format. Page indices are zero-based. On CrossInk, enable **Show Hidden Files** if the reader denies access to the saved files.
- **Dictionary.** Provide `dictionary_name`, `idx_path`, and `dict_path` under the authorized upload roots. An uncompressed `.idx` can be paired with either `.dict` or DictZip `.dict.dz`. Provide matching optional files with `ifo_path` and `syn_path`. On stock CrossPoint, `activate_now: true` selects the verified dictionary. On CrossInk, enable **Show Hidden Files** so the server can identify the active dictionary root, then select the installed dictionary on the device. [CrossPoint dictionary format](https://github.com/crosspoint-reader/crosspoint-reader/blob/2.0.0/docs/dictionary.md)
- **Wi-Fi and OPDS.** Use `action: "add"` with the new record details. To update or delete, pass the `index` and `revision` from a fresh list. Deletion and explicit password clearing require `confirmed: true`. To set a password, give `password_path` pointing to a UTF-8 text file in an authorized upload root. Leaving it out preserves the existing password on update. Use `clear_password: true` to clear it. To change a saved SSID, add the new network first, then remove the old entry. Select which network to join on the device. The tool can verify that a password is present after a write. [CrossPoint saved Wi-Fi and OPDS APIs](https://github.com/crosspoint-reader/crosspoint-reader/blob/2.0.0/docs/webserver-endpoints.md#opds-server-api)
- **Sleep gallery.** Provide up to eight authorized image paths in `gallery_paths` and choose `custom` or `cover_custom` as the mode. Preview is enabled by default. In `cover_custom`, the reader tries the book cover when it sleeps from the reading screen and uses the custom images as fallback. On stock CrossPoint use `deactivate_fixed: true` when applying a gallery that would be blocked by `/sleep.bmp`. The server exports a backup and renames the original on the SD card. To restore it, rename the reported backup on the card to `sleep.bmp` after checking that the destination is free. CrossInk adds images to the configured gallery and keeps its fixed fallback image. Exit File Transfer and put the reader to sleep to check the actual display. [CrossPoint sleep screen modes](https://github.com/crosspoint-reader/crosspoint-reader/blob/2.0.0/USER_GUIDE.md#37-sleep-screen)

## Reading data and device configuration

- **Reading history and statistics.** Compatible CrossPoint 2.1 and newer 2.x firmware records saved reading sessions. `epaper_get_reading_history` pages through them in reverse log order. `epaper_get_reading_stats` returns active seconds and daily totals. Both accept an optional `device_path`, inclusive reader-local `start_date` and `end_date` in `YYYY-MM-DD`, and a local `.json` export filename. For sessions crossing midnight, daily totals allocate active seconds consecutively from the logged start and use the recorded UTC offset. The session file has no timestamps for pauses. CrossInk v2.0.0 returns all-time totals with no filters, per-book totals with `device_path`, and device-wide daily totals with a date range. Enable **Show Hidden Files** to let CrossInk serve its statistics. CrossInk forward-page counts and active seconds come from separate counters, and files attributable to multiple readers are reported as ambiguous. [CrossPoint session log](https://github.com/crosspoint-reader/crosspoint-reader/blob/2.1.0rc/src/sync/ReadingSessionLog.h) · [CrossInk statistics formats](https://github.com/uxjulia/CrossInk/tree/v2.0.0/src/activities/reader)
- **Vocabulary and reader settings.** Use `epaper_update_settings` to set `vocabularyHistoryEnabled`, `libraryRecentOpenedOnly`, `showFileExtensions`, `sideButtonFollowOrientation`, and `koSyncOnSleep` when the reader exposes the setting. Save Vocabulary Lookups requires a selected dictionary. `epaper_export_vocabulary` accepts a case-insensitive `word` filter and `limit` and `offset` for pagination. Provide `output_name` with a `.json` or `.tsv` extension to export the current page in the matching `format`. TSV contains the looked-up term and its definition. [CrossPoint 2.1.0 RC release](https://github.com/crosspoint-reader/crosspoint-reader/releases/tag/2.1.0rc)
- **UI fonts.** Stock CrossPoint 2.1.0 RC and newer 2.x releases with a compatible settings API support `uiFontFamilyName` through `epaper_update_system_settings_file`. Use `epaper_install_font` with `sizes` set to `[8, 10, 12]` to prepare a CPFONT family for the UI, or choose an already installed vector family on a device that reports vector font support. Preview and apply the change using the settings workflow below, then restart the reader. If the settings file is missing, the confirmed apply first asks the reader to save its current configuration, then backs up that file. [CrossPoint UI font implementation](https://github.com/crosspoint-reader/crosspoint-reader/blob/ee5e25e/src/SdCardFontSystem.cpp)
- **System settings and restore.** Pass `values` to preview the allowlisted fields for the connected stock CrossPoint reader. Language and keyboard layouts work across supported stock releases. Front-button mappings require a board with the verified four-button remapping layout. Provide `preview` set to `false`, `confirmed` set to `true`, and the preview's `base_sha256` to apply. The server saves an exact local backup, preserves other settings, and verifies the uploaded file. Exit File Transfer to let the reader reboot and check the settings on its screen. The MCP server blocks its settings writes until it observes a new boot. To restore allowlisted fields from an earlier backup, repeat the workflow with its `backup_id` on the original reader and firmware. Keep the backup and state directory available for restore. `keyboardLayouts` uses a bitmask whose first two bits are English and French. The remaining bits are German, Spanish, Russian, Ukrainian, Belarusian, Kazakh, Hebrew, and Arabic. Use `0` for the firmware default or include at least one of bits 0 through 3. Front-button mappings use distinct physical indices 0 through 3 for Back, Confirm, Left, and Right. [CrossPoint keyboard layout mapping](https://github.com/crosspoint-reader/crosspoint-reader/blob/2.1.0rc/src/activities/util/KeyboardLayoutSet.h)
- **Transparent sleep overlay.** Pass an authorized image with transparency to `epaper_set_sleep_overlay`. The default call writes a local PNG preview. Applying with `preview` set to `false` installs an alpha-preserving BMP at `/sleep-overlay.bmp` and verifies the `transparent` or `cover_transparent` setting. To replace an existing overlay, also set `replace` to `true`. The tool backs up the original. Exit File Transfer and let the reader sleep to verify the display. [CrossPoint sleep overlays](https://github.com/crosspoint-reader/crosspoint-reader/blob/2.1.0rc/USER_GUIDE.md#37-sleep-screen)
- **Firmware staging.** Put the published `.bin` for the connected board in an authorized upload directory. `epaper_stage_firmware_update` verifies the selected model, release, SHA-256 and size. `epaper_get_capabilities` lists the verified versions by board. The manifest includes stock `2.0.0` and `2.1.0rc03` assets, the earlier `2.1.0rc` X3/X4 asset, and the CrossInk v2.0.0 X3/X4 asset. Requesting `2.1.0rc` can also match a verified `2.1.0rc03` asset. Apply with `preview` set to `false` and `confirmed` set to `true` to stage the verified image under `/firmware`. Complete installation from the SD update menu on the reader. [CrossPoint 2.0.0 assets](https://github.com/crosspoint-reader/crosspoint-reader/releases/tag/2.0.0) · [CrossPoint 2.1.0 RC assets](https://github.com/crosspoint-reader/crosspoint-reader/releases/tag/2.1.0rc) · [CrossInk SD update instructions](https://github.com/uxjulia/CrossInk/blob/v2.0.0/docs/installation.md#sd-card-firmware-update)

## Environment variables

| Variable | Purpose |
| --- | --- |
| `CROSSPIONT_UPLOAD_ROOTS` | Absolute directories from which the server can read local files. Separate multiple directories with `:` on macOS and Linux. |
| `CROSSPIONT_EXPORT_ROOT` | An existing directory for local exports, specified as an absolute path. |
| `CROSSPIONT_STATE_DIR` | An absolute directory for device selection, aliases, reading profiles, and system settings backup records. Defaults to `.crosspoint-reader-mcp` in the user's home directory. |
| `CROSSPIONT_DESKTOP_STATUS_DIR` | Optional private runtime directory from the tray configuration. Set it on clients whose sessions should appear in the tray. |
| `CROSSPIONT_WIFI_ADDRESS` | An optional fixed IPv4 address, with an optional port in the form `IPv4:port`. Automatic discovery checks IPv4 mDNS for `crosspoint.local` and CrossPoint UDP discovery (port 8134) on local broadcast interfaces. A candidate must pass the reader’s HTTP status check. |

The server also accepts the original `CPLINK_*` environment variable names. With a fixed address, the server still reads the reader's identity and checks the saved device selection. If mDNS discovery fails, open the address shown on the reader's File Transfer screen in a browser on the computer to check local connectivity.

## Verification

```sh
cargo test --locked
```

The integration tests launch the stdio server and connect it to a local mock reader. They cover tool registration, transfer verification, library confirmations and readback, settings and reading profiles, fonts, sleep images, saved reading records, dictionary installation, and credential redaction. P2 fixtures cover RC vocabulary and session logs, CrossInk statistics slots, overlay alpha, settings restore after restart, and firmware checksum rejection. Point `CROSSPOINT_TEST_RC_IMAGE` at the official X3/X4 RC or RC03 image and optionally `CROSSPOINT_TEST_X4PRO_RC_IMAGE` at the official X4 Pro RC03 image. Run `cargo test --locked --test wifi checks_published_firmware_before_staging` to exercise checksum verification, staging and rejection of another board's image against the mock. Device-menu behavior and the sleep display require validation on the reader.


## Desktop builds and release validation

Build on a native macOS Intel, macOS Apple Silicon, Windows x64, or Windows ARM64 host with the native C toolchain, Rust 1.93, Python 3.12 and the pinned packaging tools. On Windows ARM64, install LLVM and put `clang-cl` on `PATH`.

```sh
cargo install tauri-cli --version 2.13.0 --locked
cargo install cargo-about --version 0.9.3 --locked --features cli
python3 desktop/scripts/package.py x86_64-apple-darwin
```

Use `aarch64-apple-darwin`, `x86_64-pc-windows-msvc`, or `aarch64-pc-windows-msvc` on the corresponding host. Use `python` on Windows. The script stages the helper, generates dependency notices, bundles the installers and checks the installed binaries' architecture, and runs a stdio handshake from the installed path. Installers and checksums are written under `target/desktop-release`. macOS validation bundles use a local ad-hoc signature. Stable releases use Developer ID signing and notarization on macOS and Authenticode signing on Windows. The Windows installer skips WebView2 setup because the app uses native menus and dialogs and creates no webview.

For tagged releases, configure the GitHub Actions `desktop-release` environment with required reviewers and restrict its eligible refs to release tags. Supply the Developer ID certificate, password, signing identity and App Store Connect notary API key, key ID and issuer for macOS. Supply a trusted Windows signing certificate and password for Authenticode. `desktop-release.yml` builds and validates the four packages and creates a release draft. Verify the final signed packages before publishing the draft.

Record the installer SHA-256, OS and architecture, tray version, Claude Desktop and VS Code versions, reader firmware, and pass/fail for each platform. On clean systems verify first launch, single instance, login launch, local-network permission denial and recovery, distinct concurrent clients, upload verification and interruption, tray exit during transfer, keyboard and screen-reader navigation, light/dark themes and high DPI. Check upgrade from the previous version and that uninstall preserves user data. Verify at least one complete upload on a physical reader before publishing.
