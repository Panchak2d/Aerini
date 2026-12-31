import tomllib
import unittest

from helpers import SCRIPTS

ROOT = SCRIPTS.parent
# First release of each major line that clears the D-Bus advisories in the ignore list.
# Major 4, which keyring pulls in, has none.
DBUS_FIXES = {"zbus": {5: (5, 19, 2), 6: (6, 10, 0)}, "zvariant": {5: (5, 15, 2)}}


def ignored_ids(path):
    with open(path, "rb") as handle:
        entries = tomllib.load(handle)["advisories"]["ignore"]
    return {entry if isinstance(entry, str) else entry["id"] for entry in entries}


class DenyConfigTest(unittest.TestCase):
    def test_advisory_ignores_match_cargo_audit(self):
        self.assertEqual(
            ignored_ids(ROOT / "deny.toml"),
            ignored_ids(ROOT / ".cargo" / "audit.toml"),
        )

    def test_dbus_crates_with_a_fixed_release_are_locked_to_it(self):
        with open(ROOT / "Cargo.lock", "rb") as handle:
            packages = tomllib.load(handle)["package"]
        for package in packages:
            fixes = DBUS_FIXES.get(package["name"], {})
            if not fixes:
                continue
            version = tuple(map(int, package["version"].split(".")))
            if version[0] in fixes:
                with self.subTest(crate=package["name"], version=package["version"]):
                    self.assertGreaterEqual(version, fixes[version[0]])


if __name__ == "__main__":
    unittest.main()
