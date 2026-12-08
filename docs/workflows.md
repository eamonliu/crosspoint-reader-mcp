# Device workflows

Keep the reader in **File Transfer** mode while running a tool. Check `epaper_get_capabilities` when a workflow depends on firmware or hardware. Start with the [desktop and MCP client setup](getting-started.md) if you have not connected the reader yet.

## Send a book

1. From the tray, choose **Folders → Open book uploads folder** and put the book there.
2. Ask your MCP client to upload it. Give the client the absolute path if it cannot enumerate local files. The underlying tool is `epaper_upload_ebook` with `local_path`.
3. Wait for **Book transferred and verified**. CrossPoint MCP reads the SD card copy back and verifies its SHA-256.

If the tray shows **Write result needs verification**, follow the [unverified write procedure](troubleshooting.md#a-write-needs-verification).

### EPUB optimization

For EPUB uploads, the default optimizer follows the CrossPoint File Transfer image workflow. It fits raster images within 528 × 792 pixels on X3 and 480 × 800 on X4. The X4 profile is the fallback for other models. It preserves aspect ratio, avoids upscaling, converts images to grayscale JPEG at quality 85, and updates the EPUB's references and cover metadata. It preserves embedded fonts, font rules, and publication metadata when the reader reports embedded font support. The local source file stays intact. [CrossPoint File Transfer optimizer](https://github.com/crosspoint-reader/crosspoint-reader/blob/2.1.0rc/src/network/html/js/epub-optimizer.js)

Pass `"optimize_epub": false` to send the original archive and preserve its exact bytes, including embedded fonts and signatures. Use this option if the server cannot safely rewrite the archive. JPEG re-encoding can increase the size of EPUBs with compact PNGs. For an optimized upload, `data.epub_optimization` contains the original file size and SHA-256. The top-level hash and transfer size describe the file verified on the reader.

## Organize the library

Use `epaper_list_files` to find a book and reuse its `device_path`. Preview a folder creation, move, rename, or deletion with `epaper_organize_library`. After reviewing the plan, apply it with `epaper_apply_library_plan`, the returned `plan_id`, and user confirmation. Handle confirmations and expired plans in the chat that created the plan. [MCP tool reference](mcp-tools.md)

## Export reading data

### Recent books, progress, and annotations

- Use `epaper_list_recent_books` to see the saved order. Set `check_exists: true` to check whether each book is still on the SD card.
- Use a book's `device_path` with `epaper_get_reading_progress` to read its last saved EPUB or XTC position. Page indices are zero-based.
- EPUB bookmarks and clippings return separate records. Use `limit` and `offset` to page through them. Provide `output_name` and select `json` or `markdown` to export the current page.

On CrossInk, enable **Show Hidden Files** if the reader denies access to saved records.

### Reading history and statistics

Compatible stock CrossPoint 2.1 and later 2.x firmware records saved reading sessions. `epaper_get_reading_history` pages through them in reverse log order. `epaper_get_reading_stats` returns active seconds and daily totals. Both accept an optional `device_path`, inclusive reader-local `start_date` and `end_date` in `YYYY-MM-DD`, and a local `.json` export filename.

For sessions crossing midnight, daily totals allocate active seconds consecutively from the recorded start, using the session's UTC offset. The session log records active duration without recording when pauses occurred. [CrossPoint session log](https://github.com/crosspoint-reader/crosspoint-reader/blob/2.1.0rc/src/sync/ReadingSessionLog.h)

CrossInk v2.0.0 returns all-time totals without filters, per-book totals with `device_path`, and device-wide daily totals with a date range. Enable **Show Hidden Files** to let it serve statistics. CrossInk tracks forward-page counts and active seconds in separate counters. The server reports files attributable to multiple readers as ambiguous. [CrossInk statistics formats](https://github.com/uxjulia/CrossInk/tree/v2.0.0/src/activities/reader)

### Vocabulary

On supported firmware, use `epaper_update_settings` to enable `vocabularyHistoryEnabled`. **Save Vocabulary Lookups** requires a selected dictionary. Use `epaper_export_vocabulary` to page with `limit` and `offset` or filter by `word` without regard to case. Provide `output_name` with a `.json` or `.tsv` extension and the matching `format` to export the current page. TSV includes the looked-up term and its definition. [CrossPoint 2.1.0 RC release](https://github.com/crosspoint-reader/crosspoint-reader/releases/tag/2.1.0rc)

## Install a dictionary or font

### StarDict dictionaries

Call `epaper_install_dictionary` with `dictionary_name`, `idx_path`, and `dict_path`. Use an uncompressed `.idx` file with a `.dict` or DictZip `.dict.dz` file. Supply matching `.ifo` or `.syn` files through `ifo_path` or `syn_path` if available. Keep all input files in an authorized upload directory.

On stock CrossPoint, `activate_now: true` selects the verified dictionary. On CrossInk, enable **Show Hidden Files** so the server can identify the active dictionary root, then select the installed dictionary on the reader. [CrossPoint dictionary format](https://github.com/crosspoint-reader/crosspoint-reader/blob/2.0.0/docs/dictionary.md)

### Reading and UI fonts

`epaper_build_font` converts local TTF or OTF files to CPFONT v4. `epaper_list_fonts` lists installed fonts. On compatible stock CrossPoint releases, `epaper_install_font` installs a family and can set it as the active reading font.

On compatible stock CrossPoint 2.1.0 RC and newer 2.x builds, set the UI family with `uiFontFamilyName` in `epaper_update_system_settings_file`. Use `epaper_install_font` with `sizes: [8, 10, 12]` to prepare a CPFONT family for the UI. If the reader reports vector font support, you can choose an eligible installed vector family. Use the exact family name from `epaper_list_fonts`, then preview, apply, and restart the reader. [CrossPoint UI font implementation](https://github.com/crosspoint-reader/crosspoint-reader/blob/ee5e25e/src/SdCardFontSystem.cpp)

## Configure the reader

### Reader settings and profiles

Use `epaper_get_settings` to see settings exposed by the reader. `epaper_update_settings` can change settings such as `libraryRecentOpenedOnly`, `showFileExtensions`, `sideButtonFollowOrientation`, and `koSyncOnSleep` when the firmware exposes them. Use the reading profile tools to list, save, or apply sets of settings. [Settings and profile tools](mcp-tools.md)

### System settings and restore

1. Call `epaper_update_system_settings_file` with `values` to preview the allowlisted changes. Compatible stock builds expose language and keyboard layouts. Front-button mappings require a board with a verified four-button layout.
2. Apply with `preview: false`, `confirmed: true`, and the preview's `base_sha256`. If the settings file is missing, the confirmed apply asks the reader to save its current configuration before backing up the file. The server keeps an exact local backup, preserves other settings, and verifies the upload.
3. Exit File Transfer to let the reader reboot, then check the settings on its screen. The server blocks subsequent system-settings writes until it observes a new boot.

To restore the allowlisted fields, preview and apply again using the original `backup_id` on the same reader and firmware. Keep the backup and state directory available.

`keyboardLayouts` uses a bitmask. Bits 0 through 9 correspond to English, French, German, Spanish, Russian, Ukrainian, Belarusian, Kazakh, Hebrew, and Arabic, respectively. Set it to `0` for the firmware default or include at least one of bits 0 through 3.

Front-button mappings use distinct physical indices 0 through 3 for Back, Confirm, Left, and Right. [CrossPoint keyboard layout source](https://github.com/crosspoint-reader/crosspoint-reader/blob/2.1.0rc/src/activities/util/KeyboardLayoutSet.h)

### Saved Wi-Fi networks and OPDS catalogs

Use `epaper_list_wifi` or `epaper_list_opds` to get the current records. Call the corresponding management tool with `action: "add"` to create an entry. For updates and deletions, use the `index` and `revision` from a fresh list. Deletion and password clearing require `confirmed: true`.

To set a password, pass `password_path` pointing to a UTF-8 text file inside an authorized upload directory. Omitting it on an update preserves the password. Use `clear_password: true` to remove it. The tool can report whether a password is present after the write. To change an SSID, first add the new network and then remove the old entry. Select the network to join on the reader. [CrossPoint saved Wi-Fi and OPDS APIs](https://github.com/crosspoint-reader/crosspoint-reader/blob/2.0.0/docs/webserver-endpoints.md#opds-server-api)

## Customize the sleep screen

### Fixed image or gallery

Use `epaper_set_sleep_image` to preview and install a fixed image or random gallery. For a gallery, put up to eight authorized image paths in `gallery_paths` and choose `custom` or `cover_custom`. In `cover_custom`, the reader tries the book cover when it sleeps from the reading screen and falls back to the custom images. Preview is enabled by default.

On stock CrossPoint, use `deactivate_fixed: true` if an existing `/sleep.bmp` would block the gallery. The server exports a backup and renames the file on the SD card. To restore the fixed image, check that the destination is free and rename the reported on-card backup to `sleep.bmp`. CrossInk adds gallery images alongside its fixed fallback. Exit File Transfer and put the reader to sleep to check the display. [CrossPoint sleep screen modes](https://github.com/crosspoint-reader/crosspoint-reader/blob/2.0.0/USER_GUIDE.md#37-sleep-screen)

### Transparent overlay

Pass an authorized image with transparency to `epaper_set_sleep_overlay` to export a local PNG preview. To apply, set `preview: false` and choose `transparent` or `cover_transparent`. The tool writes an alpha-preserving BMP at `/sleep-overlay.bmp` and verifies the setting. Set `replace: true` to replace an existing overlay and back it up. Exit File Transfer and put the reader to sleep to check the display. [CrossPoint sleep overlays](https://github.com/crosspoint-reader/crosspoint-reader/blob/2.1.0rc/USER_GUIDE.md#37-sleep-screen)

## Stage a firmware update

1. Use `epaper_get_capabilities` to find the versions verified for the connected board. Place the matching published `.bin` in an authorized upload directory.
2. Call `epaper_stage_firmware_update` with `local_path` and `target_version`. The tool verifies the model, version, size, and SHA-256.
3. Apply with `preview: false` and `confirmed: true` to place the verified image under `/firmware`. Complete installation from the SD update menu on the reader.

The manifest includes stock `2.0.0` and `2.1.0rc03` images for supported models, an earlier `2.1.0rc` X3/X4 image, and a CrossInk v2.0.0 X3/X4 image. Requesting `2.1.0rc` can also match a verified `2.1.0rc03` image. [CrossPoint 2.0.0 assets](https://github.com/crosspoint-reader/crosspoint-reader/releases/tag/2.0.0) · [CrossPoint 2.1.0 RC assets](https://github.com/crosspoint-reader/crosspoint-reader/releases/tag/2.1.0rc) · [CrossInk SD update instructions](https://github.com/uxjulia/CrossInk/blob/v2.0.0/docs/installation.md#sd-card-firmware-update)
