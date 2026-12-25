// SPDX-License-Identifier: MIT
//! Glyph names that only TeX font encodings define. The interpreter gives
//! them a character, although the Adobe glyph list does not. Such a value
//! can contradict the outline, so it never counts as text by itself.
use super::BfString;
use std::sync::OnceLock;

/// Marks a value that a combining solidus follows.
const NEGATED: u32 = 1 << 31;

/// Whether `name` has a value only in the TeX list. A dot suffix selects a
/// variant of the same character.
pub(super) fn listed(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name);
    NAMES.binary_search_by_key(&stem, |row| row.0).is_ok()
}

/// Whether the text of a simple character code can come from the TeX list.
/// A character at its own ASCII code has its ordinary name.
pub(super) fn possible(code: u32, text: &BfString) -> bool {
    static VALUES: OnceLock<Vec<u32>> = OnceLock::new();
    let value = match text {
        BfString::Char(ch) => u32::from(*ch),
        BfString::String(text) => {
            let mut chars = text.chars();
            match (chars.next(), chars.next(), chars.next()) {
                (Some(ch), None, None) => u32::from(ch),
                (Some(ch), Some('\u{338}'), None) => u32::from(ch) | NEGATED,
                _ => return false,
            }
        }
    };
    code <= 255
        && value != code
        && VALUES
            .get_or_init(|| {
                let mut values: Vec<_> = NAMES.iter().map(|row| row.1).collect();
                values.sort_unstable();
                values.dedup();
                values
            })
            .binary_search(&value)
            .is_ok()
}

#[rustfmt::skip]
const NAMES: &[(&str, u32)] = &[
    ("Digamma", 0x3dd), ("Finv", 0x2132), ("Gmir", 0x2141), ("Ifractur", 0x2111),
    ("Omegainv", 0x2127), ("Rfractur", 0x211c), ("Yen", 0xa5),
    ("angbracketleft", 0x3008), ("angbracketleftBig", 0x2329),
    ("angbracketleftBigg", 0x2329), ("angbracketleftbig", 0x2329),
    ("angbracketleftbigg", 0x2329), ("angbracketright", 0x3009),
    ("angbracketrightBig", 0x232a), ("angbracketrightBigg", 0x232a),
    ("angbracketrightbig", 0x232a), ("angbracketrightbigg", 0x232a),
    ("anticlockwise", 0x21ba), ("approxorequal", 0x224a), ("archleftdown", 0x21b6),
    ("archrightdown", 0x21b7), ("arrowbothv", 0x2195), ("arrowdblbothv", 0x21d5),
    ("arrowhookleft", 0x21aa), ("arrowhookright", 0x21a9), ("arrowleftbothalf", 0x21bd),
    ("arrowlefttophalf", 0x21bc), ("arrownortheast", 0x2197), ("arrownorthwest", 0x2196),
    ("arrowparrleftright", 0x21c6), ("arrowparrrightleft", 0x21c4),
    ("arrowrightbothalf", 0x21c1), ("arrowrighttophalf", 0x21c0),
    ("arrowsoutheast", 0x2198), ("arrowsouthwest", 0x2199), ("arrowtailleft", 0x21a2),
    ("arrowtailright", 0x21a3), ("arrowtripleleft", 0x21da), ("arrowtripleright", 0x21db),
    ("backslashBig", 0x2216), ("backslashBigg", 0x2216), ("backslashbig", 0x2216),
    ("backslashbigg", 0x2216), ("bardbl", 0x2016), ("barshort", 0x2223), ("beth", 0x2136),
    ("between", 0x226c), ("bracehtipdownleft", 0xfe37), ("bracehtipdownright", 0xfe37),
    ("bracehtipupleft", 0xfe38), ("bracehtipupright", 0xfe38), ("braceleftBig", 0x7b),
    ("braceleftBigg", 0x7b), ("braceleftbig", 0x7b), ("braceleftbigg", 0x7b),
    ("bracerightBig", 0x7d), ("bracerightBigg", 0x7d), ("bracerightbig", 0x7d),
    ("bracerightbigg", 0x7d), ("bracketleftBig", 0x5b), ("bracketleftBigg", 0x5b),
    ("bracketleftbig", 0x5b), ("bracketleftbigg", 0x5b), ("bracketrightBig", 0x5d),
    ("bracketrightBigg", 0x5d), ("bracketrightbig", 0x5d), ("bracketrightbigg", 0x5d),
    ("ceilingleft", 0x2308), ("ceilingleftBig", 0x2308), ("ceilingleftBigg", 0x2308),
    ("ceilingleftbig", 0x2308), ("ceilingleftbigg", 0x2308), ("ceilingright", 0x2309),
    ("ceilingrightBig", 0x2309), ("ceilingrightBigg", 0x2309), ("ceilingrightbig", 0x2309),
    ("ceilingrightbigg", 0x2309), ("check", 0x2713), ("circleR", 0xae), ("circleS", 0x24c8),
    ("circleasterisk", 0x229b), ("circlecopyrt", 0xa9), ("circledivide", 0x2298),
    ("circledot", 0x2299), ("circledotdisplay", 0x2299), ("circledottext", 0x2299),
    ("circleequal", 0x2257), ("circleminus", 0x2296), ("circlemultiplydisplay", 0x2297),
    ("circlemultiplytext", 0x2297), ("circleplusdisplay", 0x2295),
    ("circleplustext", 0x2295), ("circlering", 0x229a), ("clockwise", 0x21bb),
    ("complement", 0x2201), ("contintegraldisplay", 0x222e), ("contintegraltext", 0x222e),
    ("coproduct", 0x2a3f), ("coproductdisplay", 0x2210), ("coproducttext", 0x2210),
    ("daleth", 0x2138), ("dblarrowdwn", 0x21ca), ("dblarrowheadleft", 0x219e),
    ("dblarrowheadright", 0x21a0), ("dblarrowup", 0x21c8), ("defines", 0x225c),
    ("diamondmath", 0x22c4), ("diamondsolid", 0x29eb), ("difference", 0x224f),
    ("dividemultiply", 0x22c7), ("dotplus", 0x2214), ("downfall", 0x22ce),
    ("downslope", 0x27cd), ("epsilon1", 0x3b5), ("epsiloninv", 0x220d),
    ("equaldotleftright", 0x2252), ("equaldotrightleft", 0x2253),
    ("equalorfollows", 0x22df), ("equalorgreater", 0x2a96), ("equalorless", 0x2a95),
    ("equalorprecedes", 0x22de), ("equalorsimilar", 0x2242), ("equalsdots", 0x2251),
    ("equivasymptotic", 0x224d), ("flat", 0x266d), ("floorleft", 0x230a),
    ("floorleftBig", 0x230a), ("floorleftBigg", 0x230a), ("floorleftbig", 0x230a),
    ("floorleftbigg", 0x230a), ("floorrightBig", 0x230b), ("floorrightBigg", 0x230b),
    ("floorrightbig", 0x230b), ("floorrightbigg", 0x230b), ("follownotdbleqv", 0x2aba),
    ("follownotslnteql", 0x2ab6), ("followornoteqvlnt", 0x22e9), ("follows", 0x227b),
    ("followsequal", 0x2ab0), ("followsorcurly", 0x227d), ("followsorequal", 0x227f),
    ("forces", 0x22a9), ("forcesbar", 0x22aa), ("fork", 0x22d4), ("frown", 0x2322),
    ("geomequivalent", 0x224e), ("greaterdbleqlless", 0x2a8c), ("greaterdblequal", 0x2267),
    ("greaterdot", 0x22d7), ("greaterlessequal", 0x22db), ("greatermuch", 0x226b),
    ("greaternotdblequal", 0x2a8a), ("greaternotequal", 0x2a88),
    ("greaterorapproxeql", 0x2a86), ("greaterorequalslant", 0x2a7e),
    ("greaterornotdbleql", 0x2269), ("greaterornotequal", 0x2269),
    ("greaterornotsimilar", 0x22e7), ("greaterorsimilar", 0x2273),
    ("harpoondownleft", 0x21c3), ("harpoondownright", 0x21c2), ("harpoonleftright", 0x21cc),
    ("harpoonrightleft", 0x21cb), ("harpoonupleft", 0x21bf), ("harpoonupright", 0x21be),
    ("hatwide", 0x302), ("hatwider", 0x302), ("hatwidest", 0x302), ("integerdivide", 0x2216),
    ("integraldisplay", 0x222b), ("integraltext", 0x222b), ("intercal", 0x1d40),
    ("intersectiondbl", 0x22d2), ("intersectiondisplay", 0x22c2),
    ("intersectionsq", 0x2293), ("intersectiontext", 0x22c2), ("latticetop", 0x22a4),
    ("lessdbleqlgreater", 0x2a8b), ("lessdblequal", 0x2266), ("lessdot", 0x22d6),
    ("lessequalgreater", 0x22da), ("lessmuch", 0x226a), ("lessnotdblequal", 0x2a89),
    ("lessnotequal", 0x2a87), ("lessorapproxeql", 0x2a85), ("lessorequalslant", 0x2a7d),
    ("lessornotdbleql", 0x2268), ("lessornotequal", 0x2268), ("lessornotsimilar", 0x22e6),
    ("lessorsimilar", 0x2272), ("logicalanddisplay", 0x2227), ("logicalandtext", 0x2227),
    ("logicalordisplay", 0x2228), ("logicalortext", 0x2228), ("lscript", 0x2113),
    ("maltesecross", 0x2720), ("measuredangle", 0x2221), ("multicloseleft", 0x22c9),
    ("multicloseright", 0x22ca), ("multimap", 0x22b8), ("multiopenleft", 0x22cb),
    ("multiopenright", 0x22cc), ("nand", 0x22bc), ("natural", 0x266e),
    ("negationslash", 0x338), ("notapproxequal", 0x2247), ("notarrowboth", 0x21ae),
    ("notarrowleft", 0x219a), ("notarrowright", 0x219b), ("notbar", 0x2224),
    ("notdblarrowboth", 0x21ce), ("notdblarrowleft", 0x21cd), ("notdblarrowright", 0x21cf),
    ("notexistential", 0x2204), ("notfollows", 0x2281), ("notfollowsoreql", 0x2ab0 | NEGATED),
    ("notforces", 0x22ae), ("notforcesextra", 0x22af), ("notgreaterdblequal", 0x2267 | NEGATED),
    ("notgreaterequal", 0x2271), ("notgreaterorslnteql", 0x2a7e | NEGATED),
    ("notlessdblequal", 0x2266 | NEGATED), ("notlessequal", 0x2270),
    ("notlessorslnteql", 0x2a7d | NEGATED), ("notprecedesoreql", 0x2aaf | NEGATED),
    ("notsatisfies", 0x22ad), ("notshortbar", 0x2224), ("notshortparallel", 0x2226),
    ("notsimilar", 0x2241), ("notsubseteql", 0x2288), ("notsubsetordbleql", 0x2ac5 | NEGATED),
    ("notsubsetoreql", 0x228a), ("notsuperseteql", 0x2289),
    ("notsupersetordbleql", 0x2ac6 | NEGATED), ("notsupersetoreql", 0x228b),
    ("nottriangeqlleft", 0x22ec), ("nottriangeqlright", 0x22ed), ("nottriangleleft", 0x22ea),
    ("nottriangleright", 0x22eb), ("notturnstile", 0x22ac), ("orunderscore", 0x22bb),
    ("owner", 0x220b), ("parallelshort", 0x2225), ("parenleftBig", 0x28),
    ("parenleftBigg", 0x28), ("parenrightBig", 0x29), ("parenrightBigg", 0x29),
    ("parenrightbig", 0x29), ("parenrightbigg", 0x29), ("perpcorrespond", 0x2a5e),
    ("pi1", 0x3d6), ("planckover2pi", 0x210f), ("planckover2pi1", 0x210f),
    ("precedenotdbleqv", 0x2ab9), ("precedenotslnteql", 0x2ab5),
    ("precedeornoteqvlnt", 0x22e8), ("precedesequal", 0x2aaf), ("precedesorcurly", 0x227c),
    ("precedesorequal", 0x227e), ("prime", 0x2032), ("primereverse", 0x2035),
    ("productdisplay", 0x220f), ("producttext", 0x220f), ("radicalBig", 0x221a),
    ("radicalBigg", 0x221a), ("radicalbig", 0x221a), ("radicalbigg", 0x221a),
    ("radicalbt", 0x221a), ("radicaltp", 0x221a), ("radicalvertex", 0x221a),
    ("revasymptequal", 0x22cd), ("revsimilar", 0x223d), ("rho1", 0x3f1),
    ("rightanglene", 0x231d), ("rightanglenw", 0x231c), ("rightanglese", 0x231f),
    ("rightanglesw", 0x231e), ("satisfies", 0x22a8), ("sharp", 0x266f), ("shiftleft", 0x21b0),
    ("shiftright", 0x21b1), ("similarequal", 0x2243), ("slashBig", 0x2f), ("slashBigg", 0x2f),
    ("slashbig", 0x2f), ("slashbigg", 0x2f), ("slurabove", 0x2322), ("slurbelow", 0x2323),
    ("smile", 0x2323), ("squaredot", 0x22a1), ("squareimage", 0x228f), ("squareminus", 0x229f),
    ("squaremultiply", 0x22a0), ("squareoriginal", 0x2290), ("squareplus", 0x229e),
    ("squaresmallsolid", 0x25aa), ("squaresolid", 0x25a0), ("squiggleright", 0x21dd),
    ("star", 0x22c6), ("subsetdbl", 0x22d0), ("subsetdblequal", 0x2ac5),
    ("subsetnoteql", 0x228a), ("subsetornotdbleql", 0x2acb), ("subsetornoteql", 0x2acb),
    ("subsetsqequal", 0x2291), ("supersetdbl", 0x22d1), ("supersetdblequal", 0x2ac6),
    ("supersetnoteql", 0x228b), ("supersetornotdbleql", 0x2acc), ("supersetornoteql", 0x2acc),
    ("supersetsqequal", 0x2292), ("suppress", 0x337), ("tie", 0x2040), ("tildewide", 0x2dc),
    ("tildewider", 0x2dc), ("tildewidest", 0x2dc), ("triangle", 0x25b3),
    ("triangledownsld", 0x25bc), ("triangleinv", 0x25bd), ("triangleleft", 0x25c3),
    ("triangleleftequal", 0x22b4), ("triangleleftsld", 0x25c0), ("triangleright", 0x25b9),
    ("trianglerightequal", 0x22b5), ("trianglerightsld", 0x25b6), ("trianglesolid", 0x25b2),
    ("turnstileleft", 0x22a2), ("turnstileright", 0x22a3), ("uniondbl", 0x22d3),
    ("uniondisplay", 0x22c3), ("unionmulti", 0x228e), ("unionmultidisplay", 0x228e),
    ("unionmultitext", 0x228e), ("unionsq", 0x2294), ("unionsqdisplay", 0x2294),
    ("unionsqtext", 0x2294), ("uniontext", 0x22c3), ("upslope", 0x27cb), ("vector", 0x20d7),
    ("vextenddouble", 0x2225), ("vextendsingle", 0x2223), ("visiblespace", 0x2423),
    ("wreathproduct", 0x2240),
];

#[cfg(test)]
mod tests {
    use super::{BfString, NAMES, listed, possible};
    use std::collections::HashSet;

    #[test]
    fn no_listed_name_has_an_adobe_value() {
        let source = include_str!("../../../../../src/pdf_font_data.h");
        let numbers = |start: &str| -> Vec<usize> {
            let body = source.split_once(start).unwrap().1;
            body.split_once("};")
                .unwrap()
                .0
                .split(|c: char| !c.is_ascii_hexdigit() && c != 'x')
                .filter(|v| !v.is_empty())
                .map(|v| {
                    v.strip_prefix("0x").map_or_else(
                        || v.parse().unwrap(),
                        |hex| usize::from_str_radix(hex, 16).unwrap(),
                    )
                })
                .collect()
        };
        let bytes: Vec<u8> = numbers("pdf_glyph_names[] = {")
            .into_iter()
            .map(|n| n as u8)
            .collect();
        let names: Vec<_> = bytes.split(|b| *b == 0).collect();
        let adobe: HashSet<_> = numbers("pdf_agl[] = {")
            .as_chunks::<2>()
            .0
            .iter()
            .map(|row| names[row[0]])
            .collect();
        assert!(adobe.contains(b"circleplus".as_slice()));
        assert!(NAMES.is_sorted_by(|a, b| a.0 < b.0));
        for (name, _) in NAMES {
            assert!(!adobe.contains(name.as_bytes()), "{name}");
        }
    }

    #[test]
    fn a_name_needs_its_complete_stem() {
        assert!(listed("suppress"));
        assert!(listed("circledot.alt"));
        assert!(!listed("suppressed"));
        assert!(!listed("circleplus"));
        assert!(!listed(""));
    }

    #[test]
    fn ordinary_ascii_codes_are_not_candidates() {
        assert!(!possible(40, &BfString::Char('(')));
        assert!(possible(16, &BfString::Char('(')));
        assert!(!possible(300, &BfString::Char('(')));
        assert!(possible(32, &BfString::Char('\u{337}')));
        assert!(possible(9, &BfString::String("\u{2ab0}\u{338}".into())));
        assert!(!possible(9, &BfString::String("\u{2ab0}x".into())));
        assert!(!possible(9, &BfString::String(String::new())));
    }
}
