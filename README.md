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
| Fixed sleep image | `epaper_set_sleep_image` exports a preview by default. It can also back up and replace `/sleep.bmp`. |

When listing the entire SD card, follow `next_cursor` until it is `null`. Use the returned `device_path` to look up, download, or organize a book. Uploads preserve existing books and verify the uploaded copy by reading it back and comparing its SHA-256 hash. Downloads and local exports preserve existing files. If a tool returns `unknown`, check the result on the reader before trying again.

This implementation follows the original project's Wi-Fi tools and HTTP behavior. Fixed sleep images and Wi-Fi font installation target the **Xteink X3 running CrossPoint 2.0.0**. Other features depend on the interfaces and capabilities reported by the reader.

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

The integration tests launch the stdio server and connect it to a local mock reader. They cover tool registration, transfer verification, library confirmations and readback, settings and reading profiles, fonts, and sleep images. The tests compare the SHA-256 hashes of sample CPFONT files with those produced by the original converter.
