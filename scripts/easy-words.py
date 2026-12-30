#!/usr/bin/env python3
# Copyright (c) 2026 DefoAI UG (haftungsbeschränkt).
# SPDX-License-Identifier: GPL-3.0-only

"""Makes the list of words that are too easy to guess as a password: crates/engine/src/easy.txt.

The engine refuses a password that is just one common word. English words come from the Mac's own list; this one has
those of the other languages SealedOff speaks. Every word is folded, one a line and sorted: without capitals or accents,
katakana as hiragana, ß as ss. The engine folds what the user types in the same way.

  python3 -I scripts/easy-words.py fetch <folder>          fetches the sources (about 30 MB)
  python3 -I scripts/easy-words.py make <folder>           writes the list from them
  python3 -I scripts/easy-words.py make <folder> --any     also if a source is not the file the list was made from

JMdict is published anew every day and keeps no old file, so one that is fetched later has another hash. Then `make`
stops, unless --any is given.

How it works:
1. FrequencyWords by Hermit Dave (https://github.com/hermitdave/FrequencyWords, CC BY-SA 4.0) has the most common words
   of German, French, Spanish, Italian, Portuguese, Dutch, Korean and Arabic, counted in film subtitles. JMdict
   (https://www.edrdg.org/jmdict/j_jmdict.html, CC BY-SA 4.0) has the Japanese ones with their readings.
2. jieba's dictionaries (https://github.com/fxsjy/jieba, MIT) give the most common Chinese words, simplified and
   traditional, and pinyin-data (https://github.com/mozillazg/pinyin-data, MIT) how each character is read.
3. scripts/easy-words.txt, written for SealedOff, adds what people choose as a password and no count of words finds,
   such as "ichliebedich" or "motdepasse".
4. Some words are added in a second spelling: Korean as it comes out of an English keyboard, Japanese in Latin letters,
   Chinese in pinyin, and German with "ae" for "ä".

Where it fits:
- Run by hand when the sources or easy-words.txt change; the list it writes is committed.
- crates/engine/src/easy.rs reads the list, and its `folded` has to do the same as `fold` here.
- scripts/third-party-notices.py names the sources and their licences.
"""
import collections
import gzip
import hashlib
import os
import re
import sys
import unicodedata
import urllib.request

# The list this script writes, and the words that were written by hand.
ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
OUT = os.path.join(ROOT, "crates", "engine", "src", "easy.txt")
OURS = os.path.join(ROOT, "scripts", "easy-words.txt")
# Where the sources are published, at fixed versions but for JMdict, which only has its newest.
FREQUENCY = "https://raw.githubusercontent.com/hermitdave/FrequencyWords/525f9b560de45753a5ea01069454e72e9aa541c6/content/2018/"
JMDICT = "http://ftp.edrdg.org/pub/Nihongo/JMdict_e.gz"
JIEBA = "https://raw.githubusercontent.com/fxsjy/jieba/v0.42.1/"
# Each source as file name -> (address, SHA-256). The hashes are of the files fetched on 2026-12-30, from which the
# committed list was made.
SOURCES = {
    "de.txt": (FREQUENCY + "de/de_50k.txt",
               "d9e50546fd7e8b6fe6542a2b33c51d1331092b2a3916ec09f80d97856068705b"),
    "fr.txt": (FREQUENCY + "fr/fr_50k.txt",
               "f81f7c570b6433764da99aa30f4dfb08d81c5926301377b709af23a13b1f9596"),
    "es.txt": (FREQUENCY + "es/es_50k.txt",
               "dcff3ad4316192f4dc4ff7d26e637c6ff314ef1ca0f3f720c5649018a71056c0"),
    "it.txt": (FREQUENCY + "it/it_50k.txt",
               "bb96cdcb56d28342c1e909db6b2525448b7767136b7e86a2ccc649a1be66fc19"),
    "pt.txt": (FREQUENCY + "pt/pt_50k.txt",
               "f97704382f97273ff59488b1885e7ac90d20f81fd92e5fbad3e3ce43633f495c"),
    "pt_br.txt": (FREQUENCY + "pt_br/pt_br_50k.txt",
               "a61d6f2ede97c5daad5fb3907b72a228f0aff12668be6d24da590d20804fa611"),
    "nl.txt": (FREQUENCY + "nl/nl_50k.txt",
               "099bd0c27b514d54284360ad9ce2b4ef7b6903b22e848b67ab10f6aa2adb4baa"),
    "ko.txt": (FREQUENCY + "ko/ko_50k.txt",
               "8d00401b6728c8d6feeaa5455583c1a33408dd020aae4aa55609b25004d1d99d"),
    "ar.txt": (FREQUENCY + "ar/ar_50k.txt",
               "bbe98b4b92902b392bdefa2e555a108fdb42a5dd79d261674be5ab666229e19f"),
    "JMdict_e.gz": (JMDICT,
                    "2c0cb0f0deaae6dd70afb8d16f78ed105350ca6604f90ec35831e760372b1198"),
    "jieba.txt": (JIEBA + "jieba/dict.txt",
                 "7197c3211ddd98962b036cdf40324d1ea2bfaa12bd028e68faa70111a88e12a8"),
    "jieba-big.txt": (JIEBA + "extra_dict/dict.txt.big",
                     "b16011275c42955ccd81fc1adecc93a59dbb7926af69d93fc95d4943d40f6aad"),
    "pinyin.txt": ("https://raw.githubusercontent.com/mozillazg/pinyin-data/v0.15.0/pinyin.txt",
                  "6170ab4ff7c9740fe765b1d35e6d3ad43554dd02874199388db513c44dcddf9d"),
}
# How many of the most common words of each language are kept, and how often a word has to occur to be one of them.
MOST, LEAST = 4000, 3
# The languages that put spaces between words, so that their words could be counted.
SPACED = ["de", "fr", "es", "it", "pt", "pt_br", "nl", "ko", "ar"]

# Letters that Unicode does not take apart into a plain letter and an accent. `folded` in easy.rs has the same table.
# The tatweel only makes an Arabic word look longer, so it is dropped.
LETTERS = str.maketrans({"ß": "ss", "æ": "ae", "œ": "oe", "ø": "o", "ł": "l", "đ": "d", "ı": "i",
                         "ς": "σ", "\N{ARABIC TATWEEL}": None})


def fold(s):
    """Returns `s` as the list has it: without capitals and accents, and with katakana as hiragana."""
    s = unicodedata.normalize("NFKD", s).lower().translate(LETTERS)
    s = "".join(c for c in s if not unicodedata.category(c).startswith("M"))
    s = "".join(chr(ord(c) - 0x60) if "ァ" <= c <= "ヶ" else c for c in s)
    return unicodedata.normalize("NFC", s)


# ---- Korean, as its keys lie on an English keyboard (the two-set layout every Korean uses) ----
# The keys of each part of a Korean syllable, in Unicode's order: 19 first consonants, 21 vowels, and 28 endings, of
# which the first is none.
LEAD = "r R s e E f a q Q t T d w W c z x v g".split()
VOWEL = "k o i O j p u P h hk ho hl y n nj np nl b m ml l".split()
TAIL = " r R rt s sw sg e f fr fa fq ft fx fv fg a q qt t T d w c z x v g".split(" ")


def keys(word):
    """Returns the letters that typing the Korean `word` gives on an English keyboard, or None if it is not all Hangul.

    Unicode numbers the syllables from U+AC00 by first consonant, vowel and ending, so each part can be calculated.
    """
    out = ""
    for c in word:
        n = ord(c) - 0xAC00
        if not 0 <= n < 11172:
            return None
        out += LEAD[n // 588] + VOWEL[n % 588 // 28] + TAIL[n % 28]
    return out.lower()


# ---- Japanese in Latin letters ------------------------------------------------------------------
# Each hiragana with its romaji, in the regular spelling that follows the table's rows: し is "si" here, not "shi".
KANA = {}
for row, line in [("", "あいうえお"), ("k", "かきくけこ"), ("s", "さしすせそ"), ("t", "たちつてと"),
                  ("n", "なにぬねの"), ("h", "はひふへほ"), ("m", "まみむめも"), ("r", "らりるれろ"),
                  ("g", "がぎぐげご"), ("z", "ざじずぜぞ"), ("d", "だぢづでど"), ("b", "ばびぶべぼ"),
                  ("p", "ぱぴぷぺぽ")]:
    for v, k in zip("aiueo", line):
        KANA[k] = row + v
KANA |= {"や": "ya", "ゆ": "yu", "よ": "yo", "わ": "wa", "を": "wo", "ん": "n", "ゔ": "vu"}
# From the regular spelling to the one that follows the sound, applied in this order.
HEARD = [("sy", "sh"), ("si", "shi"), ("ty", "ch"), ("ti", "chi"), ("tu", "tsu"), ("hu", "fu"),
         ("zy", "j"), ("zi", "ji")]


def romaji(word):
    """Returns the kana `word` in Latin letters twice: as it is typed ("si") and as it sounds ("shi").

    Returns an empty list if the word has anything but kana in it.
    """
    out, double = "", False
    # Go through the word kana by kana. Katakana is first moved to the hiragana at the same place in its own block.
    for c in unicodedata.normalize("NFKC", word):
        c = chr(ord(c) - 0x60) if "ァ" <= c <= "ヶ" else c
        # A small っ doubles the consonant after it; the long-vowel mark ー is left out.
        if c == "っ":
            double = True
            continue
        if c == "ー":
            continue
        # A small ゃ, ゅ or ょ changes the "i" before it: "ki" and ゃ are "kya". A small vowel replaces the vowel before it.
        if c in "ゃゅょ" and out.endswith("i"):
            out = out[:-1] + "y" + {"ゃ": "a", "ゅ": "u", "ょ": "o"}[c]
            continue
        if c in "ぁぃぅぇぉ" and out:
            out = out[:-1] + "aiueo"["ぁぃぅぇぉ".index(c)]
            continue
        if c not in KANA:
            return []
        out += (KANA[c][0] if double else "") + KANA[c]
        double = False
    # The second spelling is made from the first.
    heard = out
    for a, b in HEARD:
        heard = heard.replace(a, b)
    return [out, heard.replace("cch", "tch")]


def commonest(counts):
    """Returns the MOST most common words of `counts`, without those that occur fewer than LEAST times."""
    # Sorted by count and then by the word itself, so that the same sources always give the same list.
    ranked = sorted(((n, w) for w, n in counts.items() if n >= LEAST), key=lambda x: (-x[0], x[1]))
    return [w for _, w in ranked[:MOST]]


# A word: letters of any script without digits or underscores, and the vowel marks of Arabic, which are not letters.
WORD = re.compile(r"(?:[^\W\d_]|[\N{ARABIC FATHATAN}-\N{ARABIC WAVY HAMZA BELOW}])+")


def spaced(data, shortest):
    """Returns the common words of a language that puts spaces between them, from a list of FrequencyWords.

    Each line is a word and how often it was counted. Words of fewer than `shortest` letters are left out.
    """
    counts = collections.Counter()
    for line in data.decode("utf-8").splitlines():
        word, n = unicodedata.normalize("NFC", line).lower().rsplit(" ", 1)
        if WORD.fullmatch(word) and len(word) >= shortest:
            counts[word] += int(n)
    return commonest(counts)


def japanese(data):
    """Yields the common Japanese words of JMdict: as written, as read, and in Latin letters.

    JMdict marks the most common words of a newspaper with "nf" and the number of the 500 they are among: nf01 has the
    first 500.
    """
    for entry in re.findall(r"<entry>.*?</entry>", gzip.decompress(data).decode("utf-8"), re.S):
        rank = [int(n) for n in re.findall(r"_pri>nf(\d\d)<", entry)]
        if not rank or min(rank) > MOST // 500:
            continue
        for kind in ("k", "r"):
            # Of several spellings, those with a mark are the common ones.
            for form in re.findall(rf"<{kind}eb>([^<]+)</{kind}eb>(?:(?!</{kind}_ele>).)*<{kind}e_pri>", entry, re.S):
                if len(form) >= 2:
                    yield form
                yield from romaji(form)


def chinese(small, big, readings):
    """Yields the common Chinese words, simplified and traditional, and their pinyin without spaces.

    `small` and `big` are jieba's two dictionaries, `readings` is the file of pinyin-data.
    """
    # The first reading of each character is the most common one.
    first = {}
    for line in readings.decode("utf-8").splitlines():
        m = re.match(r"U\+([0-9A-F]+): ([^,\s]+)", line)
        if m:
            first[chr(int(m[1], 16))] = m[2]

    def words(data):
        """Returns {word: count} for the entries of a dictionary that have two or more characters, all of them Chinese.
        """
        rows = (line.split(" ") for line in data.decode("utf-8").splitlines())
        return {r[0]: int(r[1]) for r in rows
                if len(r[0]) >= 2 and all("一" <= c <= "鿿" for c in r[0])}
    # The larger dictionary also has the traditional spellings. Only what the first one lacks is taken from it, so that
    # both kinds of writing get their full share of words.
    simplified = words(small)
    traditional = {w: n for w, n in words(big).items() if w not in simplified}
    for w in commonest(simplified) + commonest(traditional):
        yield w
        if all(c in first for c in w):
            said = "".join(first[c] for c in w)
            yield said
            # On a keyboard without ü, pinyin is typed with a v.
            yield re.sub("[üǖǘǚǜ]", "v", said)


def fetch(folder):
    """Downloads every source into `folder`. The hashes are only checked by `make`."""
    os.makedirs(folder, exist_ok=True)
    for name, (url, _) in SOURCES.items():
        with urllib.request.urlopen(url, timeout=60) as r, open(os.path.join(folder, name), "wb") as h:
            h.write(r.read())
        print(name)


def make(folder, take_any):
    """Writes the list from the sources in `folder`. `take_any` accepts files other than those named in SOURCES."""
    # Read every source, and refuse one that is not the file the committed list was made from.
    data = {}
    for name, (_, want) in SOURCES.items():
        with open(os.path.join(folder, name), "rb") as h:
            data[name] = h.read()
        got = hashlib.sha256(data[name]).hexdigest()
        if got != want and not take_any:
            sys.exit(f"easy words: {name} is {got}, not what the list was made from: record it in "
                     "SOURCES, or --any to try it")
    # Collect the words of all sources. They are folded only at the end.
    out = set()
    for lang in SPACED:
        for w in spaced(data[lang + ".txt"], 2 if lang == "ko" else 3):
            out.add(w)
            if lang == "de":
                # German is also typed without the keys for the umlauts.
                out.add(w.replace("ä", "ae").replace("ö", "oe").replace("ü", "ue"))
            if lang == "ko":
                out.add(keys(w) or w)
    out.update(japanese(data["JMdict_e.gz"]))
    out.update(chinese(data["jieba.txt"], data["jieba-big.txt"], data["pinyin.txt"]))
    # The words written by hand: what is after a # is a comment.
    with open(OURS, encoding="utf-8") as h:
        for line in h:
            for w in line.split("#")[0].split():
                out.add(w)
                out.add(keys(w) or w)
                out.update(romaji(w))
    # Fold everything, and drop single letters and whatever has a digit or a space in it.
    lines = sorted({f for f in map(fold, out) if len(f) >= 2 and not re.search(r"[\s\d]", f)})
    with open(OUT, "w", encoding="utf-8") as h:
        h.write("\n".join(lines) + "\n")
    print(f"{len(lines)} words, {os.path.getsize(OUT)} bytes")


if __name__ == "__main__":
    if len(sys.argv) < 3 or sys.argv[1] not in ("fetch", "make"):
        sys.exit(__doc__)
    fetch(sys.argv[2]) if sys.argv[1] == "fetch" else make(sys.argv[2], "--any" in sys.argv)
