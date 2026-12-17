import math
from textstats import word_count, sentence_count, top_words, reading_time, slugify
checks = [
 ("wc empty", lambda: word_count("") == 0),
 ("wc apostrophe", lambda: word_count("don't stop") == 2),
 ("wc digits", lambda: word_count("route 66, exit 9") == 4),
 ("wc punctuation only", lambda: word_count("... --- !!!") == 0),
 ("sc empty", lambda: sentence_count("") == 0),
 ("sc spaces", lambda: sentence_count("   ") == 0),
 ("sc run", lambda: sentence_count("Wait... What?! Yes.") == 3),
 ("sc trailing", lambda: sentence_count("One. Two") == 2),
 ("top ties", lambda: top_words("b a c b a c", 2) == [("a", 2), ("b", 2)]),
 ("top case", lambda: top_words("The the THE cat", 1) == [("the", 3)]),
 ("top n0", lambda: top_words("a b", 0) == []),
 ("top negative", lambda: top_words("a b", -1) == []),
 ("rt zero", lambda: reading_time("") == 0),
 ("rt round up", lambda: reading_time("w " * 201) == 2),
 ("rt wpm", lambda: reading_time("w " * 10, wpm=5) == 2),
 ("slug empty", lambda: slugify("") == ""),
 ("slug ends", lambda: slugify("  --Hi, there!--  ") == "hi-there"),
 ("slug runs", lambda: slugify("a   b___c") == "a-b-c"),
]
def raises():
    try: reading_time("w", wpm=0)
    except ValueError: return True
    return False
checks.append(("rt wpm 0 raises", raises))
passed = 0
for name, f in checks:
    try: ok = bool(f())
    except Exception: ok = False
    passed += ok
    if not ok: print("FAIL", name)
print(f"{passed}/{len(checks)}")
