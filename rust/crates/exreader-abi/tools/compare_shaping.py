# SPDX-License-Identifier: MIT
"""Compare text shaping through two trusted 64-bit EXReader SDKs.

The default corpus uses repository fixtures. --font-dir adds locally installed
fonts when available. Font hashes, skipped faces, errors and the first few
differences are recorded so that machines can compare the same coverage.
"""

import argparse
from collections import Counter
from contextlib import ExitStack
import ctypes as c
import hashlib
from itertools import groupby, product
import json
import math
from pathlib import Path
import random
import struct
import sys
import unicodedata

sys.path.insert(0, str(Path(__file__).resolve().parent))
from compare_layouts import Engine, Error, N, P, ROOT, tool_run

FIXTURES = ROOT / 'tests/fixtures'
WP7 = FIXTURES / 'wp7'
U = c.c_uint32
GLYPH = struct.Struct('=QQIffffI')
FIELDS = ('start', 'end', 'glyph', 'advance_x', 'advance_y', 'offset_x', 'offset_y', 'flags')
TOLERANCE = .002
# Include real single-axis curves, at and on either side of a quantized
# coordinate. Select glyphs by text, never by a platform-specific glyph ID.
LOCAL_VARIABLE = (
    ('NotoSansSC-VF.ttf', 'hani', '天地人文图书漢字国國会、。明天一'),
    ('NotoSerifSC-VF.ttf', 'hani', '天地人文图书漢字国國会、。明天一'),
    ('SitkaVF.ttf', 'latn', 'AVWgQ0O1469aßÆÉïßW'),
)
WORDS = {
    "ar": ["ب", "بب", "ببت", "تت", "سلام", "العربية", "اللّٰه", "لَا", "لَّا", "بَبِتّ", "اَلسَّلَامُ عَلَيْكُمْ", "سُؤَالٌ", "بُّ", "بََ", "بـب", "ب\u200cت", "ب\u200dت", "لا", "لآ", "لأ", "لا إله إلا الله", "آ", "بَفِّ", "رَأْس", "زِيَارَة", "تَشْكِيل", "بببببببب", "بّ\u200dَتَث", "مُحَمَّد", "نستعلیق", "غَيبٌ", "ب(ب)ب"],
    "he": ["שלום", "שָׁלוֹם", "שְׁ", "בֵּ", "אֶרֶץ", "אְֽ", "נִקּוּד", "עָלֶיךָ", "א(ב)ג", "אַ בָּ גֻּ", "יִשְׂרָאֵל"],
    "lat": ["A", "Å", "Ā", "á", "Ầ", "X́", "x̣́", "ạ́", "á̇", "ẍ", "fi", "office", "fí", "f́fi", "ff́i", "الع", "β́", "́", "a͏́", "a\u200cb", "a\u200db", "a️", "A\u00adV", "-- — –", "가", " ȷ", "A V", "AVATAR", "ĳ", "ÁVẁ", "O̊", "Ǿ", "ÁB̂c", "A\tB", "ß", "אב", "ä́"],
    "deva": ["क्", "क़", "कु", "किं", "किताब", "कर्म", "क्षि", "कि", "क्ष", "क्ष्म", "र्\u200dक", "क्रि", "हिन्दी", "संस्कृतम्", "क्\u200dष", "क्\u200cष", "स्त्री", "प्रति", "अक्षर", "नमस्ते", "ज्ञ", "ज्\u200dञ", "राष्ट्र"],
    "ea": ["甲乙、。", "中AⅤ", "田︀", "（）[]「」", "ノート", "￥，", "甲乙", "AV", "（）", "A漢字", "一二三", "AÁ", "1 —。", "、。！？々", "「漢。」", "☀️", "一󠄀", "一󠄁"],
    "em": ["😀", "☺️", "☀︎", "❤", "👩\u200d💻", "👩\u200d👩\u200d👧\u200d👦", "1️⃣", "👍🏿", "🏳️\u200d🌈", "🇨🇳", "🇺🇸", "💕", "👨\u200d👩\u200d👦", "🏽", "💡", "🧑🏼\u200d🤝\u200d🧑🏾", "a\u200d", "A", "B"],
}
# Tags with trailing spaces are intentional four-byte OpenType tags.
SCRIPTS = (
    ("thai", ["LeelawUI.ttf", "tahoma.ttf", "arial.ttf"],
     ["กำ", "ก่ำ", "น้ำ", "ดำ", "ที่", "เก่ง", "เบื่อ", "เป็น", "จันทร์", "สวัสดีค่ะ", "กรุงเทพฯ", "กุ่", "ภาษาไทย", "อักขระ", "กำลัง", "้", "จิ๊ะ", "เกาะ", "กำลังใจ", "ปั่น"]),
    ("lao ", ["LeelawUI.ttf", "tahoma.ttf"],
     ["ກຳ", "ກ່ຳ", "ສະບາຍດີ", "ລາວ", "ເມືອງ", "ນ້ຳ", "ປື້ມ", "ສະບາຍດີ", "່", "ກິ້"]),
    ("mymr", ["mmrtext.ttf", "mmrtextb.ttf", "arial.ttf"],
     ["မြန်မာ", "မြန်မာစာ", "ခင်ဗျား", "မင်္ဂလာပါ", "ဇော်ဂျီ", "ဆင့်", "အင်္ဂလိပ်", "ကိုယ်", "ကြောင်း", "ကျောင်း", "ကျေးဇူးတင်ပါတယ်", "ဗ္ဗ", "က္က", "ေ", "င်္ဂ", "ဂျီ", "က္\u200dက", "ဝါ", "ကာ", "၏", "အောင်", "တက္ကသိုလ်"]),
    ("khmr", ["LeelawUI.ttf", "arial.ttf"],
     ["ខ្មែរ", "កម្ពុជា", "សួស្តី", "ក្តី", "កែ", "ក្រ", "អក្សរ", "ភាសា", "ស្អាត", "ទឹក", "ឆ្នាំ", "កេ", "កៀ", "កោ", "កំ", "ក្ក", "អ្នក", "ក្\u200dរ", "ក្\u200cរ", "្ក", "េ", "អង្គរ", "មួយ", "ព្រះរាជាណាចក្រ"]),
    ("hang", ["malgun.ttf", "msyh.ttc"],
     ["가", "가", "각", "각ᆨ", "각", "각가", "한국", "한글", "안녕하세요", "ᄀ", "한국어", "ᄉᆞᆯ", "ᆞ", "한〮"]),
    ("tibt", ["himalaya.ttf"],
     ["བོད་ཡིག", "ལྷ་ས།", "སྐད", "རྒྱ", "ཨོཾ", "སྒྲ", "ཀུ", "ཀི", "བཀྲ་ཤིས་", "ཥྚ", "རླུང"]),
    ("sinh", ["Nirmala.ttc"],
     ["සිංහල", "ශ්\u200dරී", "ක්\u200dර", "ක්ෂ", "සි", "ආයුබෝවන්", "කෙ", "කෝ", "කෞ", "සංස්කෘතිය", "ඇය", "පොත"]),
    ("geor", ["sylfaen.ttf", "segoeui.ttf"],
     ["ქართული", "გამარჯობა", "აბგ", "ᲐᲑᲒ"]),
    ("armn", ["sylfaen.ttf", "tahoma.ttf"],
     ["Հայերեն", "բարև", "մն", "ﬁ", "ﬓ"]),
    ("cyrl", ["times.ttf", "calibri.ttf", "arial.ttf"],
     ["язы́к", "Й", "Й", "русский", "Ӱ", "дтг", "ѐ", "ѻ҃", "́"]),
    ("grek", ["times.ttf", "calibri.ttf"],
     ["ἀεί", "Ά", "ἄ", "ᾆ", "Ἅ", "Ελληνικά", "θάλασσα", "Σίσυφος"]),
    ("kana", ["YuGothM.ttc", "msgothic.ttc", "NotoSansSC-VF.ttf", "msjh.ttc"],
     ["かな", "カタカナ", "わ゙", "が", "チャート", "「ァィィュ」", "䌶一―，", "漢字、。、", "１２３", "A右ー左ァabc", "﨑髙"]),
    ("hani", ["NotoSansSC-VF.ttf", "simsun.ttc", "msjh.ttc", "YuGothM.ttc"],
     ["一二三", "。，“”！？", "𠮷野家", "⼀㊀", "﨑", "書︁體", "𰻞", "車国", "（）〔〕「」", "…——"]),
    ("arab", ["segoeui.ttf", "arial.ttf", "times.ttf", "tahoma.ttf"],
     ["السَّلَامُ عَلَيْكُمْ", "رِضًا", "كلمة", "فارسـی", "ﷲ", "محمدٌ", "إِنَّ", "ﺳَﻼَمٌ", "اهلاً", "آ", "أ", "إ", "اۚبِب", "بّۭ", "شَدَّة", "می\u200cروم", "كِتَاب", "أهْلًا\u200d", "ࢲڤ", "لا\u200cلا"]),
)
SUPPLEMENTARY = (
    ("ethi", ["ebrima.ttf", "ebrimabd.ttf", "segoeui.ttf"],
     ["ሀሁሂሃ", "አማርኛ", "ኢትዮጵያ", "ሰላም", "ሀ፝፟"]),
    ("thaa", ["mvboli.ttf", "arial.ttf"],
     ["ދިވެހި", "ރާއްޖެ", "ބަސް", "އަ", "ން", "ނެގި"]),
    ("nko ", ["ebrima.ttf", "ebrimabd.ttf"],
     ["ߒߞߏ", "ߓߊߟߊ߲", "ߒߞߏ߫", "ߒߒߒ", "ߒߍ߫", "ߓߏ߬ߟߏ"]),
    ("cans", ["gadugi.ttf"],
     ["ᐁᐂᐃᐄ", "ᐃᓄᒃᑎᑐᑦ", "ᓇᓄᖅ", "ᐁᑎᐧᐦ"]),
    ("cher", ["gadugi.ttf"],
     ["ᎣᏏᏲ", "ᏣᎳᎩ", "ᎠᎡᎢ"]),
    ("brai", ["seguisym.ttf", "l_10646.ttf"],
     ["⠁⠃⠉", "⠓⠑⠇⠇⠕", "⣿⠭"]),
    ("syrc", ["seguihis.ttf", "segoeui.ttf"],
     ["ܫܠܡܐ", "ܐܒܓ", "ܣܘܪܝܝܐ", "ܫܲܠܵܡܵܐ"]),
    ("phag", ["phagspa.ttf", "phagspab.ttf"],
     ["ꡀꡁꡂ", "ꡌꡜꡞ", "ꡮꡗꡋ"]),
    ("talu", ["ntailu.ttf"],
     ["ᦑᦺᦟᦹᧉ", "ᦀᦁᦂᦃ", "ᦗᦲᧈ"]),
    ("tale", ["taile.ttf"],
     ["ᥖᥭᥰ", "ᥐᥝᥱ", "ᥑᥖᥭ"]),
    ("runr", ["seguihis.ttf"],
     ["ᚠᚢᚦᚨᚱᚲ", "ᚠᚢᚦ"]),
    ("ogam", ["seguihis.ttf"],
     ["᚛ᚑᚌᚐᚋ᚜", "ᚁᚂᚃ"]),
    ("vai ", ["ebrima.ttf"],
     ["ꕙꔤ", "ꔀꔁꔂ"]),
    ("adlm", ["ebrima.ttf"],
     ["𞤀𞤁𞤂", "𞤊𞤵𞤤𞤢", "𞤀𞤣𞤤𞤢𞤥"]),
    ("mym2", ["mmrtext.ttf", "LeelawUI.ttf"],
     ["မြန်မာ", "ကြေ", "ကျောင်း", "မင်္ဂလာပါ", "ကောင်"]),
    ("math", ["cambria.ttc", "seguisym.ttf"],
     ["ℵ⊗", "x²+y=∞", "𝐴+𝐵=𝐶", "∑₁ⁿ𝐱⃗"]),
    ("dflt", ["segoeui.ttf", "arial.ttf", "msyh.ttc"],
     ["123 ", "mi مل", "ذهّب", "à", "A🇺🇸😊☀", "ミ １２３！", "שָׁלוֹם", "မြန်မာ"]),
)


class ShapeOptions(c.Structure):
    _fields_ = [('size', c.c_float), ('flags', U), ('direction', U), ('script', U),
                ('language', U), ('features', P), ('count', N), ('before', U),
                ('after', U), ('control', P * 3)]


def tag(name):
    return int.from_bytes(name.encode('ascii'), 'big') if name else 0


def instances(name):
    """Include intermediate coordinates and corners of the font design space."""
    if any(font == name for font, _, _ in LOCAL_VARIABLE):
        for weight in (550, 555, 559, 560, 700):
            yield (('wght', weight),)
    if name in ('variable.ttf', 'colrv1-var.ttf'):
        for weight in (100, 200, 300, 500, 600, 700, 800, 900):
            yield (('wght', weight),)
    if name == 'variable.ttf':
        for width in (50, 62.5, 75, 112.5, 125, 137.5, 150):
            yield (('wdth', width),)
        for weight, width in product((100, 900), (50, 150)):
            yield (('wght', weight), ('wdth', width))


def open_engine(stack, path, data, axes=()):
    engine = Engine(path, [(data, 0)], [(0, tag(key), value) for key, value in axes])
    sdk = engine.sdk
    stack.callback(sdk.exr_font_free, engine.font)
    sdk.exr_shape_defaults.restype = ShapeOptions
    sdk.exr_free.argtypes = [P]
    sdk.exr_free.restype = None
    for fn in (sdk.exr_shape, sdk.exr_shape_vertical):
        fn.argtypes = [P, N, c.c_char_p, N, c.POINTER(ShapeOptions), c.POINTER(P),
                       c.POINTER(N), c.POINTER(Error)]
        fn.restype = c.c_int
    return engine


def shape(engine, text, size, direction=1, script=None, features=(), vertical=False,
          flags=0, before=0, after=0):
    sdk = engine.sdk
    opts = sdk.exr_shape_defaults()
    opts.size, opts.flags, opts.direction = size, flags, direction
    opts.script, opts.before, opts.after = tag(script), before, after
    if features:
        values = [field for key, value in features for field in (tag(key), value)]
        table = (U * len(values))(*values)
        opts.features = c.cast(table, P)
        opts.count = len(features)
    fn = sdk.exr_shape_vertical if vertical else sdk.exr_shape
    ptr, count = P(), N()
    raw = text.encode('utf-8')
    code = fn(engine.font, 0, raw, len(raw), c.byref(opts), c.byref(ptr),
              c.byref(count), c.byref(engine.error))
    try:
        if code:
            return code, []
        if count.value > 65536 or (count.value and not ptr):
            raise ValueError('Invalid short-run glyph array')
        data = c.string_at(ptr, count.value * GLYPH.size) if count.value else b''
        rows = list(GLYPH.iter_unpack(data))
        for row in rows:
            if not all(map(math.isfinite, row[3:7])):
                raise ValueError('Non-finite glyph coordinates')
        return 0, rows
    finally:
        if ptr:
            sdk.exr_free(ptr)


def difference(a, b):
    if a[0] != b[0]:
        return ('status', a[0], b[0])
    if len(a[1]) != len(b[1]):
        return ('count', len(a[1]), len(b[1]))
    for i, (left, right) in enumerate(zip(a[1], b[1])):
        for j, (x, y) in enumerate(zip(left, right)):
            if x != y and not (3 <= j <= 6 and abs(x - y) <= TOLERANCE):
                return (FIELDS[j], i, x, y)
    return None


def fixtures(full=True):
    for script, words in json.loads((WP7 / 'cases.json').read_bytes()).items():
        for kind in ('real', 'synthetic'):
            name = f'wp7/fonts/{script}-{kind}.ttf'
            for size, text in product((200, 17.5, 12) if full else (200,), words):
                yield 'wp7', name, dict(text=text, script=script, size=size)
    for face in ('noto', 'arial.ttf', 'tahoma.ttf', 'times.ttf', 'segoeui.ttf', 'calibri.ttf',
                 'Gabriola.ttf', 'Nirmala.ttc', 'msyh.ttc', 'seguiemj.ttf'):
        name = face if face == 'noto' else 'local/' + face
        sets = []
        if face not in ('seguiemj.ttf', 'Nirmala.ttc'):
            sets.append(('latin', 'lat', 1, 'latn'))
        if face in ('arial.ttf', 'tahoma.ttf', 'times.ttf', 'segoeui.ttf', 'calibri.ttf'):
            sets.extend([('arab', 'ar', 2, 'arab'), ('hebr', 'he', 2, 'hebr')])
        if face == 'msyh.ttc':
            sets.extend([('hani', 'ea', 1, 'hani'), ('vert', 'ea', 1, 'hani')])
        if face == 'Nirmala.ttc':
            sets.append(('dev2', 'deva', 1, 'deva'))
        if face == 'seguiemj.ttf':
            sets.append(('emoji', 'em', 1, None))
        for family, key, direction, script in sets:
            for text, size in product(WORDS[key], (12, 17.5, 24, 48) if full else (17.5,)):
                yield family, name, dict(text=text, size=size, direction=direction,
                                         script=script, vertical=family == 'vert')
    for path in sorted((FIXTURES / 'fonts').iterdir()):
        if path.suffix not in ('.ttf', '.otf', '.ttc'):
            continue
        if path.stem in ('glyph-only', 'pdf-cid', 'pdf-names', 'pdf-symbol', 'oversize'):
            continue
        words = ['A', 'AV', 'A V', 'VA', 'Á', 'á', 'β́', '甲乙', 'A️', '0', 'A\U000e0100']
        if path.stem.startswith(('vertical', 'cjk', 'uvs', 'combine')):
            words = WORDS['ea']
        elif path.stem.startswith(('col', 'bitmap', 'cbdt', 'svg', 'emoji')):
            words = WORDS['em']
        for text, size, vertical in product(words, (14, 17.5, 24) if full else (17.5,), (False, True)):
            yield 'special', 'fonts/' + path.name, dict(text=text, size=size, vertical=vertical)
    for face, text in product(('indic/deva-legacy.ttf', 'indic/dev2.ttf'), WORDS['deva']):
        yield 'dev', face, dict(text=text, size=24, script='deva')
    marks = ['xy', 'xxy', 'xyy', 'xya', 'xý', 'xýxy', 'x́y', 'fí', 'ff́i', 'xyxy',
             'x\u200cy', 'x\u200dy', 'Á', '́́', 'Á̇', 'á̇', 'á́', 'بَب', 'بَبَبب', 'بَلا', 'لالا']
    for direction, text, size in product((1, 2), marks, (20, 17.5)):
        yield 'attachments', 'shaping/shaping.ttf', dict(text=text, size=size, direction=direction,
                                                         features=[('ss12', 1)])


def variants():
    for family, name, opts in fixtures(False):
        if family in ('latin', 'arab', 'special', 'vert', 'hebr'):
            for flags in (1, 2, 3):
                yield family, name, dict(opts, flags=flags)
        if family in ('arab', 'hebr'):
            for before, after in [(0, 0x628), (0x628, 0), (0x628, 0x62a)]:
                yield 'context', name, dict(opts, before=before, after=after)
    names = ['local/arial.ttf', 'noto', 'shaping/shaping.ttf', 'fonts/latin-punctuation.ttf',
             'fonts/variable.ttf']
    strings = ['A V', 'A\u0301', 'fi', 'ffi', 'xy', 'Wa', 'ö', 'AV', 'A\u034fV', 'T\u0307e', '☀️', '　']
    choices = [[('liga', 0)], [('kern', 0)], [('kern', 1), ('kern', 0)],
               [('calt', 1), ('liga', 1)], [('mark', 0)], [('ss12', 1)], [('rvrn', 0)]]
    for name, text, size, features in product(names, strings, (11, 20, 33), choices):
        yield 'features', name, dict(text=text, size=size, features=features)


def script_cases():
    for script, faces, words in SCRIPTS:
        for face, text, size, prop, vertical in product(
                faces, words, (9, 16, 16.75, 22, 38), (None, script), (True, False)):
            yield script, 'local/' + face, dict(text=text, size=size, vertical=vertical,
                                                direction=2 if script == 'arab' else 1, script=prop)
    for script, faces, words in SUPPLEMENTARY:
        for face, text, prop, direction, vertical in product(
                faces, words, (None, script), (0, 1, 2), (False, True)):
            yield script, 'local/' + face, dict(text=text, size=17.5, vertical=vertical,
                                                direction=direction, script=prop)
    for script, chars in [('knda', 'ಕಖಗತ್ರಯ್'), ('taml', 'கநமதரய்'), ('telu', 'కఖగత్రయ్'),
                          ('mlym', 'കഖഗത്രയ്'), ('beng', 'কখগতরয্')]:
        for kind, base, join, tail in product(('real', 'synthetic'), chars[:-1],
                                             ('', '\u200d', '\u200c'), ('', chars[0], ' ', chars[1], chars[-3])):
            yield 'indic', f'wp7/fonts/{script}-{kind}.ttf', dict(
                text=base + chars[-1] + join + tail, script=script, size=20)
    for face, base, vowel, extra in product(('arial', 'tahoma', 'calibri', 'times', 'segoeui'),
                                            'שבוכתי', 'ְֵַָֹּֽׁׂ', ('', 'ּ', 'ׁ', 'ׂ', 'ְ')):
        yield 'hebr', f'local/{face}.ttf', dict(text=base + vowel + extra, script='hebr',
                                               direction=2, size=19)


def indic(seed, count):
    # Valid and incomplete syllables, explicit joiners, reph, medial and final forms.
    rng = random.Random(seed)
    letters = {
        'deva': 'कगतरषयमक्षअआइहजत्रशन्िाौुं़',
        'beng': 'কখগচমভবতণযরফএআলহ্ূািৈুং়',
        'guru': 'ਕਖਗਚਜਤਦਨਪਮਯਰਲਸ਼ਸਹਅਏਆ੍ਾਿੀੂੈੌ਼',
        'gujr': 'કખગચજતદનપમયરલશસહઅએઆ્ાિીૂૈૌ઼',
        'orya': 'କଖଗଚହତଦନପମଯରଲଶସଅଆଏ୍ାିୀୁେୈ଼',
        'taml': 'கஙசஞடணதநபமயரலவஹஅஆஇஎஒ்ுாீேைௌி',
        'telu': 'కఖగఘచతదనయరసఅఆఎఒపమ్ిాెేైుీ',
        'knda': 'ಕಖಗಘಚತದನಯರಸಅಆಎಒಪಮ್ಿಾೆೇೈುೀ',
        'mlym': 'കഖഗഘചതദനയരസഅആഎഒപമ്ിാെേൈുീ'}
    features = ('liga', 'locl', 'ccmp', 'rphf', 'pref', 'half', 'pstf', 'blwf', 'akhn',
                'abvs', 'kern', 'mark')
    for script, source in letters.items():
        bases = [c for c in source if unicodedata.category(c).startswith('L')]
        marks = [c for c in source if unicodedata.category(c).startswith('M')]
        virama = next(c for c in marks if 'VIRAMA' in unicodedata.name(c))
        ra = next(c for c in bases if unicodedata.name(c).endswith('LETTER RA'))
        fonts = ['local/Nirmala.ttc']
        if script == 'deva':
            fonts.extend(['indic/dev2.ttf', 'indic/deva-legacy.ttf'])
        if (WP7 / 'fonts' / (script + '-real.ttf')).exists():
            fonts.extend(f'wp7/fonts/{script}-{kind}.ttf' for kind in ('real', 'synthetic'))
        for i in range(count):
            word = rng.choice(bases)
            if i % 4 == 1:
                word = ra + virama + word
            elif i % 4 == 2:
                word += virama + rng.choice(['\u200d', '\u200c', '']) + rng.choice(bases)
            elif i % 4 == 3:
                word = rng.choice([virama, rng.choice(marks)]) + word
            word += rng.choice(marks)
            if i % 7 == 0:
                word += rng.choice(bases) + virama + ra
            if i % 5 == 0:
                word += ' ' + word
            opts = dict(text=word, size=20.5, script=script, vertical=i % 13 == 3)
            if i % 8 == 2:
                opts['features'] = [(rng.choice(features), rng.randrange(2))]
            for name in fonts:
                yield script, name, opts


def southeast(seed, count):
    rng = random.Random(seed)
    for script, letters, marks, virama, ra, medials, system in [
        ('khmr', 'កខគឃងចនឆជញដតទធបសវរហផ', 'ាិីឹឺុូួើឿៀេែៃោៅំះៈ៉៊់៌ៗ', '្', 'រ',
         ['', '៉', '៊', '៌', '\u200d៉', '\u200c៊'], 'LeelawUI.ttf'),
        ('mymr', 'ကခဂငစညတထနပမရယသဟဥဈဘလစ', 'ါာိီုူေဲံ့းျြွှှ်', '္', 'ရ',
         ['', 'ျ', 'ြ', 'ွ', 'ှ', 'ေ', 'ဲ', 'ေ\ufe00'], 'mmrtext.ttf'),
    ]:
        faces = [f'wp7/fonts/{script}-{kind}.ttf' for kind in ('real', 'synthetic')]
        faces.extend(['local/' + system, 'local/arial.ttf'])
        for i in range(count):
            word = rng.choice(letters) + rng.choice(medials)
            if i % 4 == 0:
                word += virama + ra
            elif i % 4 == 1:
                word += virama + rng.choice(letters)
            elif i % 4 == 2:
                word += virama + rng.choice(['\u200c', '\u200d']) + rng.choice(letters)
            else:
                word = rng.choice(marks) + word
            if i % 5 == 0 and script == 'mymr':
                word = 'င်္' + word
            word += rng.choice(marks)
            if i % 3 == 0:
                word += rng.choice(marks)
            if i % 7 == 0:
                word += ' ' + rng.choice(letters)
            for name in faces:
                opts = dict(text=word, size=20.25, script=script if i % 2 else None,
                            vertical=i % 8 == 1)
                if i % 8 == 4:
                    feature = rng.choice(['liga', 'pref', 'blwf', 'clig', 'rphf', 'abvs',
                                          'pstf', 'ccmp', 'mark'])
                    opts['features'] = [(feature, rng.randrange(2))]
                yield script, name, opts


def mixed_signs():
    # The shape API accepts a script for the run. The position of an
    # individual dependent vowel is independent of the selected model.
    for script, name, base in (
            ('khmr', 'wp7/fonts/khmr-real.ttf', 'ក'),
            ('mymr', 'wp7/fonts/mymr-real.ttf', 'က'),
            ('deva', 'indic/dev2.ttf', 'क'),
            ('beng', 'wp7/fonts/beng-real.ttf', 'ক'),
            ('taml', 'wp7/fonts/taml-real.ttf', 'க'),
            ('knda', 'wp7/fonts/knda-real.ttf', 'ಕ')):
        for mark in ('\u093f', '\u09bf', '\u17c1', '\u1031', '\u0e40', '\u0dd9',
                     '\u1c34', '\u0bc6', '\U00011f3f', '\u0cc3', '\u1030'):
            for tag in (None, script):
                yield 'mixed-signs', name, dict(text=base + mark, size=20, script=tag)


def corpus(seed, southeast_seed, count):
    yield from fixtures()
    yield from variants()
    for axes, text, vertical, flags in product(instances('variable.ttf'),
                                                ('AV', 'A\u0301', 'AVA', 'A V'), (False, True), range(4)):
        yield 'variable', 'fonts/variable.ttf', dict(axes=axes, text=text, size=17.5,
                                                     vertical=vertical, flags=flags)
    for name, script, text in LOCAL_VARIABLE:
        for axes, size, vertical in product(((), *instances(name)), (13, 17.5, 27.25, 48), (False, True)):
            yield 'variable', 'local/' + name, dict(axes=axes, text=text, size=size,
                                                     script=script, vertical=vertical)
    yield from script_cases()
    yield from mixed_signs()
    yield from indic(seed, count)
    yield from southeast(southeast_seed, count * 3 // 2)


def compare(paths, directory, seed, southeast_seed, count):
    groups, fonts, skipped = {}, {}, {}
    totals, differences = Counter(), []
    def instance(row):
        return row[1], row[2].get('axes', ())

    ordered = sorted(corpus(seed, southeast_seed, count), key=instance)
    for (name, axes), rows in groupby(ordered, key=instance):
        if name.startswith('local/'):
            if directory is None or not (directory / name[6:]).is_file():
                skipped[name] = skipped.get(name, 0) + sum(1 for _ in rows)
                continue
            source = directory / name[6:]
        elif name == 'noto':
            source = ROOT / 'bindings/assets/NotoSans-Regular.ttf'
        else:
            source = FIXTURES / name
        data = source.read_bytes()
        fonts[name] = hashlib.sha256(data).hexdigest()
        with ExitStack() as stack:
            pair = [open_engine(stack, path, data, axes) for path in paths]
            for key, _, opts in rows:
                args = {k: v for k, v in opts.items() if k != 'axes'}
                a, b = [shape(sdk, **args) for sdk in pair]
                diff = difference(a, b)
                if diff is not None:
                    result = 'different'
                    if len(differences) < 40:
                        differences.append(dict(font=name, group=key, options=opts, difference=diff))
                elif a[0]:
                    result = 'agreed_errors'
                else:
                    result = 'matched'
                groups.setdefault(key, Counter())[result] += 1
                totals[result] += 1
    return dict(schema='EXReader.shaping.v1', seed=seed, southeast_seed=southeast_seed,
                samples=count, tolerance=TOLERANCE,
                engines=[hashlib.sha256(p.read_bytes()).hexdigest() for p in paths],
                fonts=fonts, skipped=skipped, groups=groups, totals=totals, differences=differences)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--reference', type=Path, required=True)
    parser.add_argument('--candidate', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--font-dir', type=Path)
    parser.add_argument('--seed', type=int, default=417)
    parser.add_argument('--southeast-seed', type=int, default=312)
    parser.add_argument('--samples', type=int, default=150, help='Random words per Indic script')
    args = parser.parse_args()
    tool_run(args.output)
    if c.sizeof(P) != 8 or args.output.exists() or not 0 <= args.samples <= 2000:
        parser.error('Use 64-bit Python, a new output file and 0 to 2000 samples')
    if args.font_dir is not None and not args.font_dir.is_dir():
        parser.error('Expected a local font directory')
    result = compare([args.reference.resolve(), args.candidate.resolve()],
                     args.font_dir, args.seed, args.southeast_seed, args.samples)
    with args.output.open('x', encoding='utf-8') as stream:
        json.dump(result, stream, indent=2, allow_nan=False)
        stream.write('\n')
    print(sum(result['totals'].values()), 'cases', dict(result['totals']),
          len(result['fonts']), 'faces', len(result['skipped']), 'skipped faces')
    return int(bool(result['totals']['different']))


if __name__ == '__main__':
    sys.exit(main())
