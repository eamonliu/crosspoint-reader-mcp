# CrossPoint Reader MCP（Rust）

通过 Wi‑Fi 和 MCP 管理运行 CrossPoint 固件的阅读器。服务端以标准输入输出与 MCP 客户端通信，通过阅读器内置的 **File Transfer** 服务访问 SD 卡和公开设置。

## 快速开始

1. 安装 Rust 1.89 或以上版本，以及 C 编译器和构建工具（macOS 上可用 Xcode Command Line Tools）。构建会编译随依赖提供的 FreeType。
2. 在项目目录构建并准备本地文件夹。

   ```sh
   cargo build --release --locked
   mkdir -p mcp-files/uploads mcp-files/exports
   ```

3. 复制 [mcp.example.json](mcp.example.json)，将其中的 `/absolute/path/to/crosspoint-reader-mcp` 替换为本机项目的绝对路径，再把服务配置添加到 MCP 客户端。上传、字体转换和休眠图工具的 `local_path` 使用 `mcp-files/uploads` 内的绝对路径。
4. 电脑与阅读器连接至同一局域网。在阅读器上打开 **File Transfer → Join a Network**，保持该页面打开。调用 `epaper_discover_devices`；如果发现多台阅读器，用 `epaper_select_device` 选定目标。

## 工具

| 功能 | 工具 |
| --- | --- |
| 发现、选机、昵称 | `epaper_discover_devices`、`epaper_select_device`、`epaper_set_device_alias` |
| 状态与能力 | `epaper_get_status`、`epaper_get_capabilities` |
| 查书、上传与下载 | `epaper_list_files`、`epaper_get_file_info`、`epaper_upload_ebook`、`epaper_download_ebook` |
| 书库整理 | `epaper_organize_library` 预览建目录、移动、改名或删除，`epaper_apply_library_plan` 在用户确认后执行 |
| 设置和阅读预设 | `epaper_get_settings`、`epaper_update_settings`、`epaper_reading_profile_list`、`epaper_reading_profile_save`、`epaper_reading_profile_apply` |
| 字体 | `epaper_build_font` 在本地将 TTF 或 OTF 转成 CPFONT v4，`epaper_list_fonts` 查询目录，`epaper_install_font` 安装并可选启用 |
| 固定休眠图 | `epaper_set_sleep_image` 默认导出预览，可备份并替换 `/sleep.bmp` |

全卡列书需要沿 `next_cursor` 分页，直到它为 `null`。读取、下载和整理时可使用返回的 `device_path`。上传保留已有书籍，并通过读回 SHA‑256 校验；下载和本地导出保留已有文件。出现 `unknown` 时，先检查阅读器上的结果再重试。

本实现以原项目的 Wi‑Fi 工具和 HTTP 行为为基准。固定休眠图和 Wi‑Fi 字体安装沿用 **Xteink X3 + CrossPoint 2.0.0** 的适配条件，其他功能由设备实际返回的接口和能力决定。

## 环境变量

| 变量 | 用途 |
| --- | --- |
| `CROSSPIONT_UPLOAD_ROOTS` | 允许读取本地文件的绝对目录列表，macOS 和 Linux 使用 `:` 分隔 |
| `CROSSPIONT_EXPORT_ROOT` | 已存在的绝对导出目录 |
| `CROSSPIONT_STATE_DIR` | 保存选机、昵称和阅读预设的绝对路径，默认是用户目录下的 `.crosspoint-reader-mcp` |
| `CROSSPIONT_WIFI_ADDRESS` | 可选的固定 IPv4 地址，也可用 `IPv4:端口`。省略时通过系统解析器发现 `crosspoint.local` |

兼容原来的 `CPLINK_*` 变量名。配置固定地址后，服务仍会读取设备身份，并检查已保存的设备选择。mDNS 发现失败时，可以先在电脑上打开阅读器显示的 File Transfer 地址，确认局域网连通。

## 验证

```sh
cargo test --locked
```

集成测试启动实际 stdio 服务并连接本地模拟阅读器，覆盖工具注册、传输校验、书库确认与写入后读回、设置和预设、字体和休眠图。有一组 CPFONT 输出用原版转换器的 SHA‑256 校验。
