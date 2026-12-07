"""Build an installer and prepare the release files for one native target."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tomllib

DESKTOP = Path(__file__).resolve().parents[1]
ROOT = DESKTOP.parent
TARGETS = {
    "aarch64-apple-darwin",
    "x86_64-apple-darwin",
    "aarch64-pc-windows-msvc",
    "x86_64-pc-windows-msvc",
}


def run(*command, cwd=ROOT, **kwargs):
    return subprocess.run(command, cwd=cwd, check=True, **kwargs)


def windows_helper_env(target):
    metadata = run("cargo", "metadata", "--locked", "--format-version", "1",
                   "--filter-platform", target, stdout=subprocess.PIPE)
    packages = json.loads(metadata.stdout)["packages"]
    zlib = next(package for package in packages if package["name"] == "libz-sys")
    headers = Path(zlib["manifest_path"]).parent / "src" / "zlib"
    if not (headers / "zlib.h").is_file():
        raise SystemExit(f"Missing the bundled zlib headers in {headers}")

    env = dict(os.environ)
    # freetype-sys's published libpng build cannot see its dependency's headers.
    target_env = target.replace('-', '_')
    flags = f"CFLAGS_{target_env}"
    env["CC_SHELL_ESCAPED_FLAGS"] = "1"
    env[flags] = f'{env.get(flags, "")} -I"{headers.as_posix()}"'.strip()
    if target == "aarch64-pc-windows-msvc":
        # libpng also passes a preprocessed assembly file to the C compiler on ARM.
        if not shutil.which("clang-cl"):
            raise SystemExit("Windows ARM64 packaging requires LLVM clang-cl on PATH.")
        env[f"CC_{target_env}"] = "clang-cl"
    return env


def package(target, signed, release_tag):
    tray = tomllib.loads((DESKTOP / "Cargo.toml").read_text())["package"]["version"]
    mcp = tomllib.loads((ROOT / "Cargo.toml").read_text())["package"]["version"]
    app_config = json.loads((DESKTOP / "tauri.conf.json").read_text(encoding="utf-8"))
    product_name = app_config["productName"]
    if not tray == mcp == app_config["version"] or (release_tag and release_tag != f"v{mcp}"):
        raise SystemExit("Tag, tray, MCP and bundle versions must match.")

    host = subprocess.check_output(["rustc", "-vV"], text=True).split("host: ")[1].splitlines()[0]
    if target != host:
        raise SystemExit(f"Run this build on a native {target} runner.")
    windows = target.endswith("windows-msvc")
    extension = ".exe" if windows else ""
    kind = "nsis" if windows else "dmg"
    target_dir = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target")).resolve()
    output = target_dir / "desktop-release" / target
    output.mkdir(parents=True, exist_ok=True)
    os.environ["CARGO_TARGET_DIR"] = str(target_dir)

    helper_env = windows_helper_env(target) if windows else None
    run("cargo", "build", "--locked", "--release", "-p", "crosspoint-reader-mcp", "--target", target,
        env=helper_env)
    binary = target_dir / target / "release" / f"crosspoint-reader-mcp{extension}"
    staged = DESKTOP / "binaries" / f"crosspoint-reader-mcp-{target}{extension}"
    staged.parent.mkdir(parents=True, exist_ok=True)
    shutil.copy2(binary, staged)
    run("cargo", "test", "--locked", "-p", "crosspoint-desktop-status", "-p", "crosspoint-reader-tray")

    work = target_dir / "desktop-bundle-inputs" / target
    work.mkdir(parents=True, exist_ok=True)
    licenses = work / "rust-dependencies.html"
    about = work / "about.toml"
    about.write_text(f'''targets = ["{target}"]
accepted = ["MIT", "MIT-0", "Apache-2.0", "Apache-2.0 WITH LLVM-exception", "BSD-2-Clause", "BSD-3-Clause", "ISC", "Zlib", "MPL-2.0", "Unicode-3.0", "Unicode-DFS-2016", "Unlicense", "CC0-1.0", "OpenSSL", "0BSD", "BSL-1.0", "CDLA-Permissive-2.0", "OFL-1.1"]
''')
    run("cargo", "about", "generate", "--locked", "--workspace", "--config", str(about),
        "--output-file", str(licenses), str(DESKTOP / "scripts" / "licenses.hbs"))

    bundle = {"resources": {licenses.as_posix(): "licenses/rust-dependencies.html"}}
    if signed and windows:
        bundle["windows"] = {
            "certificateThumbprint": os.environ["WINDOWS_CERTIFICATE_THUMBPRINT"],
            "digestAlgorithm": "sha256",
            "timestampUrl": "http://timestamp.digicert.com",
            "tsp": True,
        }
    config = work / "release.json"
    config.write_text(json.dumps({"bundle": bundle}))
    args = ["--config", str(config)]
    bundle_env = dict(os.environ)
    if not signed:
        if windows:
            args.append("--no-sign")
        else:
            # Give local validation builds a code signature so macOS can identify
            # the tray and its helper when checking Local Network permissions.
            for key in ("APPLE_CERTIFICATE", "APPLE_CERTIFICATE_PASSWORD", "APPLE_API_KEY",
                        "APPLE_API_ISSUER", "APPLE_API_KEY_PATH", "APPLE_ID", "APPLE_PASSWORD",
                        "APPLE_TEAM_ID"):
                bundle_env.pop(key, None)
            bundle_env["APPLE_SIGNING_IDENTITY"] = "-"
    run("cargo", "tauri", "build", "--target", target, "--bundles", kind, *args, "--", "--locked",
        cwd=DESKTOP, env=bundle_env)

    bundles = target_dir / target / "release" / "bundle" / kind
    suffix = "-setup.exe" if windows else ".dmg"
    asset_pattern = f"{product_name}_{mcp}_*{suffix}"
    installers = list(bundles.glob(asset_pattern))
    if len(installers) != 1:
        raise SystemExit(f"Expected one installer in {bundles}, found {installers}")
    asset = output / f"{product_name.replace(' ', '-')}-{mcp}-{target}{suffix}"
    shutil.copy2(installers[0], asset)
    if signed and not windows:
        run("xcrun", "notarytool", "submit", str(asset), "--wait",
            "--key", os.environ["APPLE_API_KEY_PATH"],
            "--key-id", os.environ["APPLE_API_KEY"],
            "--issuer", os.environ["APPLE_API_ISSUER"])
        run("xcrun", "stapler", "staple", str(asset))
        run("xcrun", "stapler", "validate", str(asset))

    run(sys.executable, str(DESKTOP / "scripts" / "smoke.py"),
        str(asset), mcp, "--target", target, *(["--signed"] if signed else []))
    with asset.open("rb") as file:
        digest = hashlib.file_digest(file, "sha256").hexdigest()
    (output / f"{asset.name}.sha256").write_text(f"{digest}  {asset.name}\n", encoding="ascii", newline="\n")
    print(asset)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("target", choices=sorted(TARGETS))
    parser.add_argument("--signed", action="store_true")
    parser.add_argument("--tag")
    args = parser.parse_args()
    package(args.target, args.signed, args.tag)
