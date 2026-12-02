# CrossPoint Reader MCP (Rust)

Manage readers running CrossPoint firmware over Wi-Fi with MCP. The server communicates with MCP clients over standard input and output. It uses the reader's built-in **File Transfer** service to access the SD card and public settings.

## Quick start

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

Fixed sleep images, alpha overlays, and Wi-Fi font installation target the **Xteink X3** on stock CrossPoint 2.0.0 and 2.1.0 RC. Sleep galleries also support the X3 on CrossInk v2.0.0. Reading data and dictionary tools recognize the same releases on X3 and X4. The published CrossPoint 2.1.0 RC image for those models reports `2.1.0-rc+a2b0d48`. Run `epaper_get_capabilities` for the connected reader. [CrossPoint 2.0.0 API](https://github.com/crosspoint-reader/crosspoint-reader/blob/2.0.0/docs/webserver-endpoints.md) · [CrossPoint 2.1.0 RC API](https://github.com/crosspoint-reader/crosspoint-reader/blob/2.1.0rc/docs/webserver-endpoints.md) · [CrossInk v2.0.0 API](https://github.com/uxjulia/CrossInk/blob/v2.0.0/docs/webserver-endpoints.md)

## EPUB uploads

`epaper_upload_ebook` runs the CrossPoint File Transfer optimizer's default image workflow locally before sending an EPUB. It fits raster images within 528 × 792 pixels for X3 or 480 × 800 for X4, keeping their aspect ratio and existing size when they fit. The X4 profile is also the fallback for other reported models. The optimizer converts images to grayscale JPEG at quality 85, updates EPUB image references and cover metadata, and removes embedded fonts and their associated font rules. The original file stays on the computer. [CrossPoint File Transfer optimizer](https://github.com/crosspoint-reader/crosspoint-reader/blob/2.1.0rc/src/network/html/js/epub-optimizer.js)

Pass `"optimize_epub": false` to upload the original bytes, including embedded fonts or signatures. This option also works when the server cannot safely rewrite the archive. Other book formats follow the usual upload path. JPEG re-encoding can increase the size of some EPUBs with compact PNG images. For an optimized upload, the response includes the original file size and SHA-256 under `data.epub_optimization`. The top-level `sha256` and transfer size describe the exact file verified on the reader. [CrossPoint 2.1.0 RC release](https://github.com/crosspoint-reader/crosspoint-reader/releases/tag/2.1.0rc)

## P1 workflows

- **Reading data.** Recent books are returned in saved order. Use `check_exists: true` to check whether each book is still present. Use a book's `device_path` to read its last saved EPUB or XTC position. EPUB bookmarks and clippings return separate records. Use `limit` and `offset` to page through them. To export the current page, provide `output_name` and choose `json` or `markdown` as the format. Page indices are zero-based. On CrossInk, enable **Show Hidden Files** if the reader denies access to the saved files.
- **Dictionary.** Provide `dictionary_name`, `idx_path`, and `dict_path` under the authorized upload roots. An uncompressed `.idx` can be paired with either `.dict` or DictZip `.dict.dz`. Provide matching optional files with `ifo_path` and `syn_path`. On stock CrossPoint, `activate_now: true` selects the verified dictionary. On CrossInk, enable **Show Hidden Files** so the server can identify the active dictionary root, then select the installed dictionary on the device. [CrossPoint dictionary format](https://github.com/crosspoint-reader/crosspoint-reader/blob/2.0.0/docs/dictionary.md)
- **Wi-Fi and OPDS.** Use `action: "add"` with the new record details. To update or delete, pass the `index` and `revision` from a fresh list. Deletion and explicit password clearing require `confirmed: true`. To set a password, give `password_path` pointing to a UTF-8 text file in an authorized upload root. Leaving it out preserves the existing password on update. Use `clear_password: true` to clear it. To change a saved SSID, add the new network first, then remove the old entry. Select which network to join on the device. The tool can verify that a password is present after a write. [CrossPoint saved Wi-Fi and OPDS APIs](https://github.com/crosspoint-reader/crosspoint-reader/blob/2.0.0/docs/webserver-endpoints.md#opds-server-api)
- **Sleep gallery.** Provide up to eight authorized image paths in `gallery_paths` and choose `custom` or `cover_custom` as the mode. Preview is enabled by default. In `cover_custom`, the reader tries the book cover when it sleeps from the reading screen and uses the custom images as fallback. On stock CrossPoint use `deactivate_fixed: true` when applying a gallery that would be blocked by `/sleep.bmp`. The server exports a backup and renames the original on the SD card. To restore it, rename the reported backup on the card to `sleep.bmp` after checking that the destination is free. CrossInk adds images to the configured gallery and keeps its fixed fallback image. Exit File Transfer and put the reader to sleep to check the actual display. [CrossPoint sleep screen modes](https://github.com/crosspoint-reader/crosspoint-reader/blob/2.0.0/USER_GUIDE.md#37-sleep-screen)

## P2 and CrossPoint 2.1.0 RC workflows

- **Reading history and statistics.** CrossPoint 2.1.0 RC records saved reading sessions. `epaper_get_reading_history` pages through them in reverse log order. `epaper_get_reading_stats` returns active seconds and daily totals. Both accept an optional `device_path`, inclusive reader-local `start_date` and `end_date` in `YYYY-MM-DD`, and a local `.json` export filename. For sessions crossing midnight, daily totals allocate active seconds consecutively from the logged start and use the recorded UTC offset. The session file has no timestamps for pauses. CrossInk v2.0.0 returns all-time totals with no filters, per-book totals with `device_path`, and device-wide daily totals with a date range. Enable **Show Hidden Files** to let CrossInk serve its statistics. CrossInk forward-page counts and active seconds come from separate counters, and files attributable to multiple readers are reported as ambiguous. [CrossPoint session log](https://github.com/crosspoint-reader/crosspoint-reader/blob/2.1.0rc/src/sync/ReadingSessionLog.h) · [CrossInk statistics formats](https://github.com/uxjulia/CrossInk/tree/v2.0.0/src/activities/reader)
- **Vocabulary and RC settings.** Use `epaper_update_settings` to set `vocabularyHistoryEnabled`, `libraryRecentOpenedOnly`, `showFileExtensions`, `sideButtonFollowOrientation`, and `koSyncOnSleep` when the reader exposes the setting. Save Vocabulary Lookups requires a selected dictionary. `epaper_export_vocabulary` accepts a case-insensitive `word` filter and `limit` and `offset` for pagination. Provide `output_name` with a `.json` or `.tsv` extension to export the current page in the matching `format`. TSV contains the looked-up term and its definition. Configure a UI font with `uiFontFamilyName` through the system settings file tool. Use an installed family containing 8, 10, and 12 pt CPFONTs, or an installed vector family on a reader that reports vector support. [CrossPoint 2.1.0 RC release](https://github.com/crosspoint-reader/crosspoint-reader/releases/tag/2.1.0rc)
- **System settings and restore.** Pass `values` to preview the allowlisted fields on stock CrossPoint X3 or X4. Provide `preview` set to `false`, `confirmed` set to `true`, and the preview's `base_sha256` to apply. The server saves an exact local backup, preserves other settings, and verifies the uploaded file. Exit File Transfer to let the reader reboot and check the settings on its screen. The MCP server blocks its settings writes until it observes a new boot. To restore allowlisted fields from an earlier backup, repeat the workflow with its `backup_id` on the original reader and firmware. Keep the backup and state directory available for restore. `keyboardLayouts` uses a bitmask whose first two bits are English and French. The remaining bits are German, Spanish, Russian, Ukrainian, Belarusian, Kazakh, Hebrew, and Arabic. Use `0` for the firmware default or include at least one of bits 0 through 3. Front-button mappings use distinct physical indices 0 through 3 for Back, Confirm, Left, and Right. [CrossPoint keyboard layout mapping](https://github.com/crosspoint-reader/crosspoint-reader/blob/2.1.0rc/src/activities/util/KeyboardLayoutSet.h)
- **Transparent sleep overlay.** Pass an authorized image with transparency to `epaper_set_sleep_overlay`. The default call writes a local PNG preview. Applying with `preview` set to `false` installs an alpha-preserving BMP at `/sleep-overlay.bmp` and verifies the `transparent` or `cover_transparent` setting. To replace an existing overlay, also set `replace` to `true`. The tool backs up the original. Exit File Transfer and let the reader sleep to verify the display. [CrossPoint sleep overlays](https://github.com/crosspoint-reader/crosspoint-reader/blob/2.1.0rc/USER_GUIDE.md#37-sleep-screen)
- **Firmware staging.** Put the published X3/X4 `.bin` in an authorized upload directory. `epaper_stage_firmware_update` previews `target_version` and checks the published SHA-256 and size. Supported releases are `2.0.0` and `2.1.0rc` on stock CrossPoint, and `crossink-v2.0.0` on CrossInk. Apply with `preview` set to `false` and `confirmed` set to `true` to stage the verified image under `/firmware`. Complete installation from the SD update menu on the reader. [CrossPoint 2.0.0 assets](https://github.com/crosspoint-reader/crosspoint-reader/releases/tag/2.0.0) · [CrossPoint 2.1.0 RC assets](https://github.com/crosspoint-reader/crosspoint-reader/releases/tag/2.1.0rc) · [CrossInk SD update instructions](https://github.com/uxjulia/CrossInk/blob/v2.0.0/docs/installation.md#sd-card-firmware-update)

## Environment variables

| Variable | Purpose |
| --- | --- |
| `CROSSPIONT_UPLOAD_ROOTS` | Absolute directories from which the server can read local files. Separate multiple directories with `:` on macOS and Linux. |
| `CROSSPIONT_EXPORT_ROOT` | An existing directory for local exports, specified as an absolute path. |
| `CROSSPIONT_STATE_DIR` | An absolute directory for device selection, aliases, reading profiles, and system settings backup records. Defaults to `.crosspoint-reader-mcp` in the user's home directory. |
| `CROSSPIONT_WIFI_ADDRESS` | An optional fixed IPv4 address, with an optional port in the form `IPv4:port`. By default, the server uses the system resolver to discover `crosspoint.local`. |

The server also accepts the original `CPLINK_*` environment variable names. With a fixed address, the server still reads the reader's identity and checks the saved device selection. If mDNS discovery fails, open the address shown on the reader's File Transfer screen in a browser on the computer to check local connectivity.

## Verification

```sh
cargo test --locked
```

The integration tests launch the stdio server and connect it to a local mock reader. They cover tool registration, transfer verification, library confirmations and readback, settings and reading profiles, fonts, sleep images, saved reading records, dictionary installation, and credential redaction. P2 fixtures cover RC vocabulary and session logs, CrossInk statistics slots, overlay alpha, settings restore after restart, and firmware checksum rejection. Set `CROSSPOINT_TEST_RC_IMAGE` to the absolute path of the official `crosspoint-2.1.0rc-x3-x4.bin` and run `cargo test --locked --test wifi checks_published_firmware_before_staging` to exercise positive staging and readback against the mock. Device-menu behavior and the sleep display require validation on the reader.
