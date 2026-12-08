# MCP tool reference

CrossPoint MCP exposes its function names and argument schemas through `tools/list`. Call `epaper_get_capabilities` for the subset available on the connected reader. Its result includes `data.tools`, the reported portrait `data.panel_size` when known, and `data.firmware_versions` for verified firmware packages. [Tool definitions](../src/tools.json)

| Area | Tools |
| --- | --- |
| Discovery and identity | `epaper_discover_devices`, `epaper_select_device`, `epaper_set_device_alias` |
| Status and capabilities | `epaper_get_status`, `epaper_get_capabilities` |
| Book files | `epaper_list_files`, `epaper_get_file_info`, `epaper_upload_ebook`, `epaper_download_ebook` |
| Library changes | `epaper_organize_library`, `epaper_apply_library_plan` |
| Reader settings | `epaper_get_settings`, `epaper_update_settings`, `epaper_update_system_settings_file` |
| Reading profiles | `epaper_reading_profile_list`, `epaper_reading_profile_save`, `epaper_reading_profile_apply` |
| Fonts | `epaper_build_font`, `epaper_list_fonts`, `epaper_install_font` |
| Recent books, progress, and annotations | `epaper_list_recent_books`, `epaper_get_reading_progress`, `epaper_list_bookmarks`, `epaper_export_clippings` |
| Reading sessions | `epaper_get_reading_history`, `epaper_get_reading_stats` |
| Vocabulary and dictionaries | `epaper_export_vocabulary`, `epaper_install_dictionary` |
| Saved networks | `epaper_list_wifi`, `epaper_manage_wifi` |
| OPDS catalogs | `epaper_list_opds`, `epaper_manage_opds` |
| Sleep screens | `epaper_set_sleep_image`, `epaper_set_sleep_overlay` |
| Firmware | `epaper_stage_firmware_update` |

## Working with tool results

- Follow `next_cursor` until it is `null` to page through the full SD card listing. Reuse the returned `device_path` when looking up, downloading, or organizing a book.
- Book uploads preserve existing books. The server reads the transferred file back and compares its SHA-256. Downloads and exports preserve existing local files.
- Read `structuredContent` in a `tools/call` response for the result, status, and any error code. If the result state is `unknown`, check what was written before retrying. [Unverified write recovery](troubleshooting.md#a-write-needs-verification).
- Local file arguments must be inside an authorized upload root. Tools that save files require a configured export directory. [Local configuration](getting-started.md#local-folders-and-configuration).

## Firmware and hardware compatibility

Available functions depend on the reader's firmware, API responses, and hardware. CrossPoint 2.x uses these checks for font installation, saved reading data, dictionaries, system settings, and sleep modes. Uploads and alias changes require a reported device identity. The capabilities response exposes that check as `data.write_identity_available`.

Sleep image and overlay tools use the device's logical portrait dimensions. If the size of a custom board is unknown, supply `panel_size` with `width` and `height`.

Firmware references are version-specific. [CrossPoint 2.0.0 API](https://github.com/crosspoint-reader/crosspoint-reader/blob/2.0.0/docs/webserver-endpoints.md) · [CrossPoint 2.1.0 RC API](https://github.com/crosspoint-reader/crosspoint-reader/blob/ee5e25e/docs/webserver-endpoints.md) · [FreeInk SDK board profiles](https://github.com/Free-Ink/freeink-sdk/blob/ffbb9a245c6e90d502811e51fe1bf2becb452d02/libs/hardware/BoardConfig/include/BoardConfig.h)

[Device workflows](workflows.md) · [Troubleshooting](troubleshooting.md)
