# Development and releases

## Run the tests

From the repository root, run the headless test suite on a host with Rust 1.89 or newer and the native C toolchain. CI runs this suite on Linux.

```sh
cargo test --locked
```

The integration tests start the stdio server and connect it to a local mock reader. They cover tool registration, transfer verification, library confirmations and readback, settings, reading profiles, fonts, sleep images, saved reading records, dictionary installation, and credential redaction. Fixtures also cover RC vocabulary and reading sessions, CrossInk statistics, overlay alpha, settings restore after restart, and firmware checksum rejection.

### Verify published firmware images

Set `CROSSPOINT_TEST_RC_IMAGE` to the official X3/X4 RC or RC03 image. Optionally set `CROSSPOINT_TEST_X4PRO_RC_IMAGE` to the official X4 Pro RC03 image. Run the targeted test to exercise checksum verification, staging, and rejection of a package for another board against the mock.

```sh
cargo test --locked --test wifi checks_published_firmware_before_staging
```

Use a physical reader to verify device menu behavior and the actual sleep display.

## Build desktop installers

Use a native runner for the target architecture with Rust 1.93, Python 3.12, and its native C toolchain. On macOS, use Xcode Command Line Tools.

### Windows build prerequisites

Install the Visual C++ build tools for your architecture. On Windows ARM64, also install LLVM and put `clang-cl` on `PATH`. Use the packaging script to pass the bundled zlib headers to the Windows build.

### Package a native target

Install the pinned tools.

```sh
cargo install tauri-cli --version 2.13.0 --locked
cargo install cargo-about --version 0.9.3 --locked --features cli
```

Run the command for your host from the repository root.

| Host | Command |
| --- | --- |
| macOS Intel | `python3 desktop/scripts/package.py x86_64-apple-darwin` |
| macOS Apple Silicon | `python3 desktop/scripts/package.py aarch64-apple-darwin` |
| Windows x64 | `python desktop/scripts/package.py x86_64-pc-windows-msvc` |
| Windows ARM64 | `python desktop/scripts/package.py aarch64-pc-windows-msvc` |

The script builds and stages the MCP helper, generates dependency notices, bundles the installer, checks installed binary architecture, and runs an MCP stdio handshake from the installed path. Installers and checksums are written under `target/desktop-release`. Windows setup skips WebView2 because the tray uses native menus and dialogs.

## Prepare a release

Run the [desktop installer workflow](../.github/workflows/desktop-release.yml) manually for validation builds. These use ad-hoc macOS signing and unsigned Windows installers. Record their signing status when distributing preview builds.

For stable releases, configure the GitHub Actions `desktop-release` environment with required reviewers and restrict it to release tags. Supply the Developer ID certificate, password, signing identity, App Store Connect notary API key, key ID, and issuer for macOS. Supply a trusted Windows signing certificate and password for Authenticode. The tagged workflow builds and validates all four installers and attaches them to a release draft.

### Release verification

Record the installer SHA-256, OS and architecture, tray version, Claude Desktop and VS Code versions, reader firmware, and result for each platform. On clean systems, verify the following before publishing.

- First launch, single instance, login launch, and local-network permission denial and recovery.
- Multiple clients, successful and interrupted uploads, and tray exit during transfer.
- Keyboard and screen-reader navigation, light and dark themes, and high DPI.
- Upgrade from the previous version and uninstall with user data preserved.
- At least one complete upload on a physical reader.
