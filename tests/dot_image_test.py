import importlib.util
from pathlib import Path
import socket
import unittest
from unittest.mock import patch

spec = importlib.util.spec_from_file_location("dot_image", Path(__file__).parents[1] / "ops/dot-image.py")
image = importlib.util.module_from_spec(spec)
spec.loader.exec_module(image)


class DownloadTests(unittest.TestCase):
    def test_target(self):
        self.assertEqual(image.target("https://files.oaiusercontent.com/a?sig=b"),
                         ("files.oaiusercontent.com", "/a?sig=b"))
        for bad in ("http://files.oaiusercontent.com/a", "https://example.net/a",
                    "https://files.oaiusercontent.com.evil.test/a", "https://chatgpt.com:5000/a",
                    "https://x@chatgpt.com/a", "https://chatgpt.com/a\nHeader: value"):
            with self.assertRaises(ValueError):
                image.target(bad)

    def test_local_resolutions_never_connect(self):
        with patch("socket.getaddrinfo", return_value=[
                (socket.AF_INET, socket.SOCK_STREAM, 6, "", ("127.0.0.1", 443)),
                (socket.AF_INET6, socket.SOCK_STREAM, 6, "", ("::1", 443))]):
            with self.assertRaises(OSError):
                image.fetch("https://files.oaiusercontent.com/test")

    @patch.object(image, "PublicHTTPS")
    def test_only_bounded_success(self, conn):
        res = conn.return_value.getresponse.return_value
        res.length = None
        res.status = 302
        with self.assertRaises(ValueError):
            image.fetch("https://files.oaiusercontent.com/test")
        res.status = 200
        res.read.return_value = b"image"
        self.assertEqual(image.fetch("https://files.oaiusercontent.com/test"), b"image")
        res.read.return_value = b"a" * (image.LIMIT + 1)
        with self.assertRaises(ValueError):
            image.fetch("https://files.oaiusercontent.com/test")


if __name__ == "__main__":
    unittest.main()
