"""devtools/tokens/count_code_tokens.py: what counts as text, and bytes to tokens."""

import unittest

import count_code_tokens as c


class CountTest(unittest.TestCase):
    def test_a_blob_with_a_nul_early_is_not_text(self):
        self.assertTrue(c.is_text(b"fn main() {}\n"))
        self.assertFalse(c.is_text(b"\x89PNG\r\n\x1a\n\0\0"))
        self.assertTrue(c.is_text(b"a" * c.SNIFF + b"\0"))

    def test_tokens_are_whole_quarters_of_the_bytes(self):
        self.assertEqual(c.tokens_of(23_093_957), 5_773_489)
        self.assertEqual(c.tokens_of(32_166_292), 8_041_573)
        self.assertEqual(c.tokens_of(3), 0)


if __name__ == "__main__":
    unittest.main()
