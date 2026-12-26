"""Package the native arm64 release and verify the Finder image after mounting it."""

import os
import plistlib
import shutil
import subprocess
import sys
import tempfile
import tomllib
from pathlib import Path

from dmgbuild import build_dmg
from ds_store import DSStore
from PIL import Image, ImageSequence


WINDOW = (640, 320)
LOCATIONS = {"Sonovek.app": (158, 144), "Applications": (482, 144)}
ICON_SIZES = {
    f"icon_{size}x{size}{suffix}.png": size * scale
    for size in (16, 32, 128, 256, 512)
    for scale, suffix in ((1, ""), (2, "@2x"))
}


def make_icon(logo, work, destination):
    iconset = work / "Sonovek.iconset"
    iconset.mkdir()
    with Image.open(logo) as source:
        # Match the optical size of the neighboring system icons in Finder and the Dock.
        for name, pixels in ICON_SIZES.items():
            canvas = Image.new("RGBA", (pixels, pixels))
            side = round(pixels * 0.82)
            inset = (pixels - side) // 2
            canvas.paste(source.resize((side, side), Image.Resampling.LANCZOS), (inset, inset))
            canvas.save(iconset / name)
    subprocess.run(["iconutil", "-c", "icns", iconset, "-o", destination], check=True)


def make_app(work, binary, assets, version):
    app = work / "Sonovek.app"
    contents = app / "Contents"
    (contents / "MacOS").mkdir(parents=True)
    (contents / "Resources").mkdir()
    shutil.copy2(binary, contents / "MacOS/sonovek")
    make_icon(assets / "sonovek-1024.png", work, contents / "Resources/Sonovek.icns")
    metadata = {
        "CFBundleName": "Sonovek",
        "CFBundleDisplayName": "Sonovek",
        "CFBundleExecutable": "sonovek",
        "CFBundleIconFile": "Sonovek.icns",
        "CFBundleIdentifier": "com.sonovek.studio",
        "CFBundleInfoDictionaryVersion": "6.0",
        "CFBundlePackageType": "APPL",
        "CFBundleShortVersionString": version,
        "CFBundleVersion": version,
        "LSMinimumSystemVersion": os.environ["MACOSX_DEPLOYMENT_TARGET"],
        "LSApplicationCategoryType": "public.app-category.music",
        "NSMicrophoneUsageDescription": "Sonovek использует микрофон для записи аудиодорожек.",
    }
    (contents / "Info.plist").write_bytes(plistlib.dumps(metadata))
    subprocess.run(["codesign", "--force", "--sign", "-", app], check=True)
    return app


def verify_image(dmg, work):
    mount = work / "mounted"
    mount.mkdir()
    subprocess.run(["hdiutil", "verify", dmg], check=True)
    subprocess.run(["hdiutil", "attach", "-readonly", "-nobrowse", "-mountpoint", mount, dmg],
                   check=True)
    try:
        app = mount / "Sonovek.app"
        subprocess.run(["codesign", "--verify", "--deep", "--strict", app], check=True)
        metadata = plistlib.loads((app / "Contents/Info.plist").read_bytes())
        binary = app / "Contents/MacOS" / metadata["CFBundleExecutable"]
        assert subprocess.check_output(["lipo", "-archs", binary], text=True).strip() == "arm64"
        assert (mount / "Applications").readlink() == Path("/Applications")
        icon = app / "Contents/Resources" / metadata["CFBundleIconFile"]
        assert icon.read_bytes() == (mount / ".VolumeIcon.icns").read_bytes()
        decoded = work / "decoded.iconset"
        subprocess.run(["iconutil", "-c", "iconset", icon, "-o", decoded], check=True)
        for name, size in ICON_SIZES.items():
            with Image.open(decoded / name) as image:
                assert image.size == (size, size), name
                assert image.convert("RGBA").getchannel("A").getextrema() == (0, 255), name
        with DSStore.open(str(mount / ".DS_Store"), "r") as store:
            for name, position in LOCATIONS.items():
                assert tuple(store[name]["Iloc"]) == position, name
            assert store["."]["icvp"]["backgroundType"] == 2
        with Image.open(mount / ".background.tiff") as background:
            assert {frame.size for frame in ImageSequence.Iterator(background)} == {
                WINDOW, (WINDOW[0] * 2, WINDOW[1] * 2)
            }
    finally:
        subprocess.run(["hdiutil", "detach", mount], check=True)


def main():
    binary, assets = map(Path, sys.argv[1:])
    version = tomllib.loads(Path("Cargo.toml").read_text(encoding="utf-8"))["package"]["version"]
    dist = Path("dist").resolve()
    dist.mkdir(exist_ok=True)
    dmg = dist / f"Sonovek-{version}-macos-arm64.dmg"
    with tempfile.TemporaryDirectory() as temp:
        work = Path(temp)
        app = make_app(work, binary, assets, version)
        build_dmg(str(dmg), "Sonovek", settings={
            "format": "UDZO",
            "files": [str(app)],
            "symlinks": {"Applications": "/Applications"},
            "icon": str(app / "Contents/Resources/Sonovek.icns"),
            "background": str(assets / "background.png"),
            "hide_extensions": [app.name],
            "window_rect": ((160, 160), WINDOW),
            "icon_locations": LOCATIONS,
            "icon_size": 112,
            "text_size": 14,
        })
        verify_image(dmg, work)


if __name__ == "__main__":
    main()
