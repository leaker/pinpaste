"""Stage architecture-specific Sparkle feeds after sign-update.sh verifies all packages."""
import base64
import hashlib
import json
import os
from pathlib import Path
import plistlib
import re
import subprocess
import sys
from tempfile import TemporaryDirectory
import xml.etree.ElementTree as ET
from zipfile import ZipFile

RELEASES = "https://github.com/leaker/pinpaste/releases"
NS = "http://www.andymatuschak.org/xml-namespaces/sparkle"
ET.register_namespace("sparkle", NS)
S = "{" + NS + "}"


def enclosure(parent, path, asset, version, key, base=None):
    data = path.read_bytes()
    if len(data) != asset["size_bytes"] or hashlib.sha256(data).hexdigest() != asset["sha256"]:
        raise ValueError(f"Changed asset: {path.name}")
    signature = subprocess.check_output([
        "openssl", "pkeyutl", "-sign", "-rawin", "-inkey", key, "-in", path
    ])
    node = ET.SubElement(parent, "enclosure", {
        "url": f"{RELEASES}/download/v{version}/{path.name}",
        "length": str(len(data)), "type": "application/octet-stream",
        S + "edSignature": base64.b64encode(signature).decode(),
    })
    if base:
        node.set(S + "deltaFrom", str(base))
    return node


def windows_feed(root, data, arch, key):
    version = data["version"]
    name = f"PinPaste-{version}-windows-{arch}-setup.exe"
    asset = next(a for a in data["artifacts"] if a["filename"] == name)
    rss = ET.Element("rss", version="2.0")
    channel = ET.SubElement(rss, "channel")
    ET.SubElement(channel, "title").text = "PinPaste"
    item = ET.SubElement(channel, "item")
    ET.SubElement(item, "title").text = f"PinPaste {version}"
    ET.SubElement(item, S + "version").text = version
    ET.SubElement(item, S + "shortVersionString").text = version
    node = enclosure(item, root / name, asset, version, key)
    node.set(S + "os", f"windows-{arch}")
    ET.indent(rss)
    return ET.tostring(rss, encoding="utf-8", xml_declaration=True)


def feed(root, data, arch, key, public):
    version = data["version"]
    name = f"PinPaste-{version}-macos-{arch}.app.zip"
    asset = next(a for a in data["artifacts"] if a["filename"] == name)
    with ZipFile(root / name) as archive:
        info = plistlib.loads(archive.read("PinPaste.app/Contents/Info.plist"))
        for part in ("PinPasteUpdater.dylib", "Sparkle.framework/Versions/B/Sparkle"):
            archive.getinfo("PinPaste.app/Contents/Frameworks/" + part)
    expected = {
        "CFBundleIdentifier": "top.pinpaste.app",
        "CFBundleShortVersionString": version,
        "SUFeedURL": f"{RELEASES}/latest/download/appcast-{arch}.xml",
        "SUPublicEDKey": public,
    }
    for field, value in expected.items():
        if info.get(field) != value:
            raise ValueError(f"{name}: invalid {field}")
    build = str(info["CFBundleVersion"])
    if not re.fullmatch("[1-9][0-9]*", build):
        raise ValueError("Invalid bundle build number")
    rss = ET.Element("rss", version="2.0")
    channel = ET.SubElement(rss, "channel")
    ET.SubElement(channel, "title").text = "PinPaste"
    item = ET.SubElement(channel, "item")
    ET.SubElement(item, "title").text = f"PinPaste {version}"
    ET.SubElement(item, S + "version").text = build
    ET.SubElement(item, S + "shortVersionString").text = version
    ET.SubElement(item, S + "minimumSystemVersion").text = info["LSMinimumSystemVersion"]
    enclosure(item, root / name, asset, version, key)
    deltas = None
    seen = set()
    for patch in data.get("sparkle", []):
        filename = patch["filename"]
        if not filename.startswith(name + ".from-") or "from_build" not in patch:
            continue  # Pre-Sparkle clients use marketing versions in the JSON manifest.
        base = int(patch["from_build"])
        if not 0 < base < int(build) or base in seen:
            raise ValueError(f"Invalid or duplicate base build: {base}")
        seen.add(base)
        if deltas is None:
            deltas = ET.SubElement(item, S + "deltas")
        enclosure(deltas, root / filename, patch, version, key, base)
    ET.indent(rss)
    return build, ET.tostring(rss, encoding="utf-8", xml_declaration=True)


def stage(manifest, key):
    root = manifest.parent
    data = json.loads(manifest.read_bytes())
    public = subprocess.check_output(["openssl", "pkey", "-in", key, "-pubout", "-outform", "DER"])
    public = base64.b64encode(public[-32:]).decode()
    with TemporaryDirectory(dir=root) as tmp:
        builds = set()
        for arch in ("arm64", "x64"):
            build, xml = feed(root, data, arch, key, public)
            builds.add(build)
            windows = windows_feed(root, data, arch, key)
            (Path(tmp) / f"appcast-windows-{arch}.xml").write_bytes(windows)
            (Path(tmp) / f"appcast-{arch}.xml").write_bytes(xml)
        if len(builds) != 1:
            raise ValueError("Mismatched macOS build numbers")
        for path in Path(tmp).iterdir():
            path.replace(root / path.name)


if __name__ == "__main__":
    stage(Path(sys.argv[1]), Path(os.environ["PINPASTE_UPDATE_KEY"]))
