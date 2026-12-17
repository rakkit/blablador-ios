from textstats import word_count, sentence_count, top_words, reading_time, slugify
assert word_count("Hello, world") == 2
assert sentence_count("One. Two!") == 2
assert top_words("a b a", 1) == [("a", 2)]
assert reading_time("word " * 200) == 1
assert slugify("Hello World") == "hello-world"
print("basic ok")
