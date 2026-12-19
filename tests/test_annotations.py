"""Smoke tests for the installed wheel, including the oldest supported Python."""

import unittest
from pathlib import Path

import strato


class AnnotationsTest(unittest.TestCase):
    def test_identity(self):
        def sample(value):
            return value

        for decorate in (
            strato.blocking,
            strato.blocking(reason="Uses native I/O"),
            strato.non_blocking,
            strato.unblocker,
            strato.unblocker(),
            strato.unblocker(callable_param="target"),
            strato.unblocker(callable_param=1),
        ):
            self.assertIs(decorate(sample), sample)
            self.assertEqual(vars(sample), {})

    def test_type_marker(self):
        self.assertTrue(Path(strato.__file__).with_name("py.typed").is_file())


if __name__ == "__main__":
    unittest.main()
