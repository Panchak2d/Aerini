import re
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

from helpers import SCRIPTS

ROOT = SCRIPTS.parent
HASH_LINE = re.compile(r"^([0-9a-f]{64})  (node-v\S+-linux-x64\.tar\.xz)\r?$", re.M)


def node_version_text():
    return (ROOT / "NODE_VERSION").read_text(encoding="utf-8")


def dockerfile_joined():
    return re.sub(r"\\\n\s*", " ", (ROOT / "Dockerfile").read_text(encoding="utf-8"))


def dockerfile_pin_program():
    match = re.search(r"NODE_EXPECTED_SHA256=\"\$\(awk -v f=\"\$NODE_ARCHIVE\" '([^']+)' NODE_VERSION\)\"", dockerfile_joined())
    assert match, "pinned-hash lookup not found in Dockerfile"
    return match.group(1)


def lookup(file_text, version):
    with tempfile.TemporaryDirectory() as tmp:
        path = Path(tmp) / "NODE_VERSION"
        path.write_text(file_text, encoding="utf-8", newline="")
        archive = f"node-v{version}-linux-x64.tar.xz"
        result = subprocess.run(
            ["awk", "-v", f"f={archive}", dockerfile_pin_program(), str(path)],
            capture_output=True, text=True,
        )
        return result.stdout.strip()


@unittest.skipUnless(shutil.which("awk"), "the Dockerfile's hash lookup needs awk")
class NodePinTest(unittest.TestCase):
    def test_current_version_has_a_pinned_hash(self):
        text = node_version_text()
        version = text.splitlines()[0].strip()
        self.assertRegex(version, r"^\d+\.\d+\.\d+$")
        pinned = [(h, name) for h, name in HASH_LINE.findall(text) if name == f"node-v{version}-linux-x64.tar.xz"]
        self.assertEqual(len(pinned), 1, "NODE_VERSION needs exactly one pinned hash line for its own version")
        self.assertEqual(lookup(text, version), pinned[0][0])

    def test_hash_for_another_version_is_not_accepted(self):
        text = node_version_text()
        self.assertEqual(lookup(text, "0.0.1"), "")

    def test_lookup_ignores_windows_line_endings(self):
        text = node_version_text()
        version = text.splitlines()[0].strip()
        self.assertEqual(lookup(text.replace("\n", "\r\n"), version), lookup(text, version))

    def test_image_does_not_download_a_checksum_file_from_the_archive_origin(self):
        block = dockerfile_joined().split("COPY NODE_VERSION")[1].split("COPY Cargo.toml")[0]
        self.assertIsNone(re.search(r"curl[^&]*SHASUMS256", block))
        self.assertIn("sha256sum -c -", block)


if __name__ == "__main__":
    unittest.main()
