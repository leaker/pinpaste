"""Offline release tests. Never read or use the publisher's private key."""
import base64
import hashlib
import subprocess
import sys
import tempfile
import unittest
import xml.etree.ElementTree as ET
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "macos"))
import appcast


class WindowsFeed(unittest.TestCase):
    def test_architecture_and_signature(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            key, pub, signature = root / "key", root / "pub", root / "sig"
            subprocess.run(["openssl", "genpkey", "-algorithm", "ED25519", "-out", key], check=True)
            subprocess.run(["openssl", "pkey", "-in", key, "-pubout", "-out", pub], check=True)
            data = {"version": "1.2.3", "artifacts": []}
            for arch in ("arm64", "x64"):
                name = f"PinPaste-1.2.3-windows-{arch}-setup.exe"
                path = root / name
                path.write_bytes(arch.encode())
                data["artifacts"].append(dict(filename=name, size_bytes=len(arch),
                                               sha256=hashlib.sha256(path.read_bytes()).hexdigest()))
                rss = ET.fromstring(appcast.windows_feed(root, data, arch, key))
                item = rss.find("channel/item")
                self.assertEqual(item.findtext(appcast.S + "version"), "1.2.3")
                node, = item.findall("enclosure")
                self.assertEqual(node.get(appcast.S + "os"), "windows-" + arch)
                self.assertEqual(node.get("url"), f"{appcast.RELEASES}/download/v1.2.3/{name}")
                signature.write_bytes(base64.b64decode(node.get(appcast.S + "edSignature"), validate=True))
                subprocess.run(["openssl", "pkeyutl", "-verify", "-rawin", "-pubin", "-inkey", pub,
                                "-sigfile", signature, "-in", path], check=True)
                path.write_bytes(b"x" * len(arch))
                with self.assertRaises(ValueError):
                    appcast.windows_feed(root, data, arch, key)


if __name__ == "__main__":
    unittest.main()
