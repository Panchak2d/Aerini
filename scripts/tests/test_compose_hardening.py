import re
import unittest

from helpers import SCRIPTS

COMPOSE = (SCRIPTS.parent / "docker-compose.yml").read_text(encoding="utf-8")


def list_under(key):
    match = re.search(rf"^    {key}:\n((?:      - .*\n)+)", COMPOSE, re.M)
    return [line.strip()[2:] for line in match.group(1).splitlines()] if match else []


class ComposeHardeningTest(unittest.TestCase):
    def test_container_is_locked_down(self):
        self.assertRegex(COMPOSE, r"(?m)^    read_only: true$")
        self.assertEqual(list_under("cap_drop"), ["ALL"])
        self.assertIn("no-new-privileges:true", list_under("security_opt"))
        self.assertIn("/tmp", list_under("tmpfs"))

    def test_only_the_data_volume_is_writable(self):
        self.assertEqual(list_under("volumes"), ["aerini_data:/data"])


if __name__ == "__main__":
    unittest.main()
