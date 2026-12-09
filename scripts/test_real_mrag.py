"""Unit checks for the real-model verification runner's request parsing."""
import base64
import unittest
from unittest.mock import call, patch
from pathlib import Path
from verify_real_mrag import Application, image_bytes, check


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


class ConfigurationTests(unittest.TestCase):
    def test_disable_vision_reads_current_revision(self):
        app = Application(Path('binary'), Path('data'), Path('output'))
        current = {'revision': 'after-restart', 'models': [{'id': 'vision'}],
                   'indexing': {'vision': {'model_id': 'vision', 'max_images': 2},
                                'watch_enabled': False}}
        expected = {'revision': 'after-restart', 'models': [{'id': 'vision'}],
                    'indexing': {'vision': {'model_id': None, 'max_images': 2},
                                 'watch_enabled': False}}
        with patch.object(app, 'request', side_effect=[current, None]) as request:
            app.disable_vision()
        self.assertEqual(request.call_args_list, [call('/config'), call('/config', expected, 'PUT')])


class CompletionTests(unittest.TestCase):
    def application(self, error):
        app = Application(Path('binary'), Path('data'), Path('output'))
        status = {'indexing': False, 'queue_depth': 0, 'embedding_running': False,
                  'embedding_pending': 0, 'documents': 0, 'last_error': error}
        app.request = lambda _: status
        return app

    @patch('verify_real_mrag.time.sleep')
    def test_ready_requires_success_by_default(self, _sleep):
        with self.assertRaises(AssertionError):
            self.application('unexpected').ready()

    @patch('verify_real_mrag.time.sleep')
    def test_ready_accepts_only_explicit_expected_error(self, _sleep):
        expected = '/samples/sample-01.pdf: 未提取到文本'
        self.assertEqual(self.application(expected).ready(allowed_errors={expected})['documents'], 0)
        with self.assertRaises(AssertionError):
            self.application('unexpected').ready(allowed_errors={expected})


if __name__ == '__main__':
    unittest.main()
