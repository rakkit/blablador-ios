Implement textstats.py with these five functions. test_basic.py has a few examples; the work is checked with more tests than that.

- word_count(text) -> int: words are runs of letters, digits or apostrophes; everything else separates them. "" -> 0.
- sentence_count(text) -> int: a sentence ends at '.', '!' or '?' (a run of them counts once); trailing text without one is a sentence too; "" or only spaces -> 0.
- top_words(text, n) -> list[tuple[str, int]]: the n most frequent words, lowercased, most frequent first, ties in alphabetical order. n <= 0 -> [].
- reading_time(text, wpm=200) -> int: minutes to read, rounded up; 0 for text with no words; wpm <= 0 raises ValueError.
- slugify(title) -> str: lowercase, runs of anything that is not a letter or digit become one '-', no '-' at either end. "" -> "".
