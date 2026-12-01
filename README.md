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
| Offline dictionary | `epaper_install_dictionary` validates and installs a StarDict bundle and can activate it on stock CrossPoint. |
| Saved networks and catalogs | `epaper_list_wifi`, `epaper_manage_wifi`, `epaper_list_opds`, `epaper_manage_opds` |
| Sleep images | `epaper_set_sleep_image` previews or installs a fixed image or a random gallery and supports cover with custom fallback. |

When listing the entire SD card, follow `next_cursor` until it is `null`. Use the returned `device_path` to look up, download, or organize a book. Uploads preserve existing books and verify the uploaded copy by reading it back and comparing its SHA-256 hash. Downloads and local exports preserve existing files. If a tool returns `unknown`, check the result on the reader before trying again.

Fixed sleep images and Wi-Fi font installation target the **Xteink X3 running CrossPoint 2.0.0**. Sleep galleries support the X3 on CrossPoint 2.0.0 and CrossInk v2.0.0. Reading data and dictionary tools recognize stock CrossPoint 2.0.0, the pinned 2.1.0 release candidate, and CrossInk v2.0.0 on X3 and X4. Other features depend on the interfaces and capabilities reported by the reader. [CrossPoint File Transfer API](https://github.com/crosspoint-reader/crosspoint-reader/blob/2.0.0/docs/webserver-endpoints.md) · [CrossInk File Transfer API](https://github.com/uxjulia/CrossInk/blob/v2.0.0/docs/webserver-endpoints.md)

## P1 workflows

- **Reading data.** Recent books are returned in saved order. Use `check_exists: true` to check whether each book is still present. Use a book's `device_path` to read its last saved EPUB or XTC position. EPUB bookmarks and clippings return separate records. Use `limit` and `offset` to page through them. To export the current page, provide `output_name` and choose `json` or `markdown` as the format. Page indices are zero-based. On CrossInk, enable **Show Hidden Files** if the reader denies access to the saved files.
- **Dictionary.** Provide `dictionary_name`, `idx_path`, and `dict_path` under the authorized upload roots. An uncompressed `.idx` can be paired with either `.dict` or DictZip `.dict.dz`. Provide matching optional files with `ifo_path` and `syn_path`. On stock CrossPoint, `activate_now: true` selects the verified dictionary. On CrossInk, enable **Show Hidden Files** so the server can identify the active dictionary root, then select the installed dictionary on the device. [CrossPoint dictionary format](https://github.com/crosspoint-reader/crosspoint-reader/blob/2.0.0/docs/dictionary.md)
- **Wi-Fi and OPDS.** Use `action: "add"` with the new record details. To update or delete, pass the `index` and `revision` from a fresh list. Deletion and explicit password clearing require `confirmed: true`. To set a password, give `password_path` pointing to a UTF-8 text file in an authorized upload root. Leaving it out preserves the existing password on update. Use `clear_password: true` to clear it. To change a saved SSID, add the new network first, then remove the old entry. Select which network to join on the device. The tool can verify that a password is present after a write. [CrossPoint saved Wi-Fi and OPDS APIs](https://github.com/crosspoint-reader/crosspoint-reader/blob/2.0.0/docs/webserver-endpoints.md#opds-server-api)
- **Sleep gallery.** Provide up to eight authorized image paths in `gallery_paths` and choose `custom` or `cover_custom` as the mode. Preview is enabled by default. In `cover_custom`, the reader tries the book cover when it sleeps from the reading screen and uses the custom images as fallback. On stock CrossPoint use `deactivate_fixed: true` when applying a gallery that would be blocked by `/sleep.bmp`. The server exports a backup and renames the original on the SD card. To restore it, rename the reported backup on the card to `sleep.bmp` after checking that the destination is free. CrossInk adds images to the configured gallery and keeps its fixed fallback image. Exit File Transfer and put the reader to sleep to check the actual display. [CrossPoint sleep screen modes](https://github.com/crosspoint-reader/crosspoint-reader/blob/2.0.0/USER_GUIDE.md#37-sleep-screen)

## Environment variables

| Variable | Purpose |
| --- | --- |
| `CROSSPIONT_UPLOAD_ROOTS` | Absolute directories from which the server can read local files. Separate multiple directories with `:` on macOS and Linux. |
| `CROSSPIONT_EXPORT_ROOT` | An existing directory for local exports, specified as an absolute path. |
| `CROSSPIONT_STATE_DIR` | An absolute directory for device selection, aliases, and reading profiles. Defaults to `.crosspoint-reader-mcp` in the user's home directory. |
| `CROSSPIONT_WIFI_ADDRESS` | An optional fixed IPv4 address, with an optional port in the form `IPv4:port`. By default, the server uses the system resolver to discover `crosspoint.local`. |

The server also accepts the original `CPLINK_*` environment variable names. With a fixed address, the server still reads the reader's identity and checks the saved device selection. If mDNS discovery fails, open the address shown on the reader's File Transfer screen in a browser on the computer to check local connectivity.

## Verification

```sh
cargo test --locked
```

The integration tests launch the stdio server and connect it to a local mock reader. They cover tool registration, transfer verification, library confirmations and readback, settings and reading profiles, fonts, sleep images, saved reading records, dictionary installation, and credential redaction. CrossInk fixtures cover its progress backup slots and gallery priority. The tests compare the SHA-256 hashes of sample CPFONT files with those produced by the original converter.
