"""Unit checks for the real-model verification runner's request parsing."""
import base64
import unittest
from verify_real_mrag import image_bytes, check


class RequestTests(unittest.TestCase):
    def setUp(self):
        self.raw = b'\x89PNG\r\n\x1a\n'
        self.encoded = base64.b64encode(self.raw).decode()
        self.url = 'data:image/png;base64,' + self.encoded

    def test_chat(self):
        self.assertEqual(image_bytes({'messages': [{'content': [{'image_url': {'url': self.url}}]}]}), self.raw)

    def test_responses(self):
        self.assertEqual(image_bytes({'input': [{'content': [{'image_url': self.url}]}]}), self.raw)

    def test_anthropic(self):
        self.assertEqual(image_bytes({'messages': [{'content': [{'source': {'type': 'base64', 'data': self.encoded}}]}]}), self.raw)

    def test_ollama(self):
        self.assertEqual(image_bytes({'messages': [{'images': [self.encoded]}]}), self.raw)

    def test_no_image(self):
        with self.assertRaises(AssertionError):
            image_bytes({'messages': []})

    def test_multiple_images(self):
        with self.assertRaises(AssertionError):
            image_bytes({'images': [self.encoded, self.encoded]})

    def test_invalid_base64(self):
        with self.assertRaises(ValueError):
            image_bytes({'images': ['%%invalid%%']})

    def test_check_is_active(self):
        with self.assertRaises(AssertionError):
            check(False, 'required')


if __name__ == '__main__':
    unittest.main()
