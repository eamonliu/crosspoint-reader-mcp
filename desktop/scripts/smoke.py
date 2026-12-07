"""Run a stdio handshake against the helper from the installed package."""

import argparse
import json
import os
from pathlib import Path
import plistlib
import shutil
import struct
import subprocess
import tempfile
import time

DESKTOP = Path(__file__).resolve().parents[1]
APP_NAME = json.loads((DESKTOP / "tauri.conf.json").read_text(encoding="utf-8"))["productName"]


def run(*command, **kwargs):
    return subprocess.run(command, check=True, timeout=120, **kwargs)


def handshake(helper, version, root):
    env = dict(os.environ)
    for key in list(env):
        if key.startswith(("CROSSPIONT_", "CPLINK_")):
            del env[key]
    env.update(CROSSPIONT_TRANSPORT="wifi", CROSSPIONT_STATE_DIR=str(root / "mcp-state"))
    requests = [
        {"jsonrpc": "2.0", "id": 1, "method": "initialize",
         "params": {"protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": {"name": "Package smoke"}}},
        {"jsonrpc": "2.0", "method": "notifications/initialized"},
        {"jsonrpc": "2.0", "id": 2, "method": "tools/list"},
    ]
    result = run(str(helper), input="".join(json.dumps(request) + "\n" for request in requests),
                 text=True, encoding="utf-8", capture_output=True, env=env)
    initialize, tools = [json.loads(line) for line in result.stdout.splitlines()]
    assert initialize["id"] == 1 and initialize["result"]["serverInfo"]["version"] == version
    assert tools["id"] == 2 and any(t["name"] == "epaper_upload_ebook" for t in tools["result"]["tools"])


def windows_signatures(*targets):
    for target in targets:
        env = dict(os.environ, CROSSPOINT_SIGNATURE_FILE=str(target))
        run("powershell", "-NoProfile", "-Command",
            "$s = Get-AuthenticodeSignature -LiteralPath $env:CROSSPOINT_SIGNATURE_FILE; "
            "if ($s.Status -ne 'Valid' -or !$s.TimeStamperCertificate) { exit 1 }", env=env)


def windows_architecture(expected, *executables):
    for executable in executables:
        with executable.open("rb") as binary:
            assert binary.read(2) == b"MZ", executable
            binary.seek(0x3C)
            pe_offset, = struct.unpack("<I", binary.read(4))
            binary.seek(pe_offset)
            assert binary.read(4) == b"PE\0\0", executable
            actual, = struct.unpack("<H", binary.read(2))
            assert actual == expected, f"{executable}: machine {actual:#06x}, expected {expected:#06x}"


def windows(asset, version, root, signed, target):
    import winreg

    uninstall_key = rf"Software\Microsoft\Windows\CurrentVersion\Uninstall\{APP_NAME}"

    def installed_path():
        for view in (winreg.KEY_WOW64_64KEY, winreg.KEY_WOW64_32KEY):
            try:
                with winreg.OpenKey(winreg.HKEY_CURRENT_USER, uninstall_key, 0, winreg.KEY_READ | view) as key:
                    assert winreg.QueryValueEx(key, "DisplayName")[0] == APP_NAME
                    return Path(winreg.QueryValueEx(key, "InstallLocation")[0].strip('"'))
            except FileNotFoundError:
                continue
        return None

    def uninstall(directory):
        run(str(directory / "uninstall.exe"), "/S")
        for _ in range(100):
            if installed_path() is None and not (directory / "crosspoint-reader-mcp.exe").exists():
                return
            time.sleep(0.1)
        raise AssertionError(f"{APP_NAME} uninstall did not finish.")

    if installed_path() is not None:
        raise SystemExit(f"Run installer smoke tests in a Windows account without {APP_NAME} installed.")

    custom = root / f"安装 {APP_NAME}"

    def install_custom(check=True):
        # NSIS expects /D= last, with the path left unquoted even when it contains spaces.
        command = f'"{asset}" /S /D={custom}'
        return subprocess.run(command, executable=str(asset), check=check, timeout=120)

    user_data = Path(os.environ["LOCALAPPDATA"]) / "CrossPoint Reader"
    sentinel = user_data / "uploads" / "packaging-smoke.txt"
    sentinel.parent.mkdir(parents=True, exist_ok=True)
    with sentinel.open("x") as file:
        file.write("keep")
    try:
        run(str(asset), "/S")
        default_install = installed_path()
        assert default_install is not None
        handshake(default_install / "crosspoint-reader-mcp.exe", version, root)
        uninstall(default_install)
        assert installed_path() is None and sentinel.read_text() == "keep"

        install_custom()
        helper = custom / "crosspoint-reader-mcp.exe"
        tray = custom / "crosspoint-reader-tray.exe"
        windows_architecture(0xAA64 if target.startswith("aarch64-") else 0x8664, helper, tray)
        handshake(helper, version, root)
        assert (custom / "licenses" / "rust-dependencies.html").is_file()
        client = subprocess.Popen([str(helper)], stdin=subprocess.PIPE, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        try:
            blocked = install_custom(check=False)
            assert blocked.returncode != 0 and client.poll() is None
        finally:
            client.stdin.close()
            try:
                client.wait(timeout=10)
            except subprocess.TimeoutExpired:
                client.kill()
                client.wait()
        install_custom()
        handshake(helper, version, root)
        if signed:
            windows_signatures(asset, helper, tray, custom / "uninstall.exe")
        uninstall(custom)
        assert not helper.exists() and sentinel.read_text() == "keep"
    finally:
        sentinel.unlink()


def macos(asset, version, root, signed, target):
    mount = root / "mounted"
    mount.mkdir()
    # Tauri attaches this project's MIT license to the DMG.
    run("hdiutil", "attach", str(asset), "-mountpoint", str(mount), "-nobrowse", "-readonly",
        input="Y\n", text=True, capture_output=True)
    app_bundle = f"{APP_NAME}.app"
    installed = root / f"安装 {app_bundle}"
    try:
        run("ditto", str(mount / app_bundle), str(installed))
    finally:
        run("hdiutil", "detach", str(mount))
    contents = installed / "Contents"
    with (contents / "Info.plist").open("rb") as file:
        info = plistlib.load(file)
    assert info["LSUIElement"] is True
    assert info["CFBundleDisplayName"] == APP_NAME
    icon = contents / "Resources" / info["CFBundleIconFile"]
    assert icon.read_bytes() == (DESKTOP / "icons" / "icon.icns").read_bytes()
    assert (contents / "Resources" / "licenses" / "rust-dependencies.html").is_file()
    helper = contents / "MacOS" / "crosspoint-reader-mcp"
    architecture = "arm64" if target.startswith("aarch64-") else "x86_64"
    for executable in (helper, contents / "MacOS" / "crosspoint-reader-tray"):
        result = run("lipo", "-archs", str(executable), text=True, capture_output=True)
        assert result.stdout.split() == [architecture], executable
    run("codesign", "--verify", "--deep", "--strict", str(installed))
    if signed:
        run("xcrun", "stapler", "validate", str(installed))
        run("spctl", "--assess", "--type", "execute", str(installed))
    handshake(helper, version, root)
    shutil.rmtree(installed)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("installer", type=Path)
    parser.add_argument("version")
    parser.add_argument("--target", required=True)
    parser.add_argument("--signed", action="store_true")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="crosspoint-package-") as directory:
        smoke = windows if os.name == "nt" else macos
        smoke(args.installer.resolve(), args.version, Path(directory), args.signed, args.target)
    print("Installed helper completed the stdio handshake and returned its tool list.")
