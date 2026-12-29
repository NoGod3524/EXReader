// SPDX-License-Identifier: MIT
//! Keep CID decoding independent of whether the supplied face has CJK ink.
//! Without a program the interpreter substitutes a one-byte simple font.
use super::{Array, Dict, FontQuery, InterpreterSettings, Name};
use hayro_interpret::font::{FallbackFontQuery, FontData, StandardFont};
use hayro_interpret::hayro_cmap::{CharacterCollection, CidFamily};
use std::{collections::HashMap, sync::Arc};

/// Map an Adobe-Japan1 CID to the scalar required from a host face.
pub(crate) fn japan_scalar(code: u32) -> Option<char> {
    super::identity::Profile::Adobe.lookup(code)
}

/// The descendant of a composite font whose program the file does not have.
fn unembedded<'a>(dict: &Dict<'a>) -> Option<Dict<'a>> {
    if dict.get::<Name<'_>>(b"Subtype").as_deref() != Some(b"Type0") {
        return None;
    }
    let child = dict
        .get::<Array<'a>>(b"DescendantFonts")?
        .iter::<Dict<'a>>()
        .next()?;
    let missing = match child.get::<Dict<'_>>(b"FontDescriptor") {
        Some(descriptor) => ![b"FontFile".as_slice(), b"FontFile2", b"FontFile3"]
            .iter()
            .any(|key| descriptor.contains_key(key)),
        None => !child.contains_key(b"FontDescriptor"),
    };
    missing.then_some(child)
}

#[derive(PartialEq)]
enum Mapping {
    Predefined,
    Identity(CidFamily),
}

/// Identity maps codes to CIDs only. Require an Adobe collection that can
/// supply the Unicode mapping when the PDF omits ToUnicode.
fn mapping(dict: &Dict<'_>) -> Option<Mapping> {
    let child = unembedded(dict)?;
    let encoding = dict.get::<Name<'_>>(b"Encoding")?;
    match encoding.as_str() {
        "Identity-H" | "Identity-V" => {
            let family = super::identity::declared_collection(dict, &child)?;
            family.ucs2_cmap()?;
            Some(Mapping::Identity(family))
        }
        name if name.starts_with("Identity") => None,
        _ => Some(Mapping::Predefined),
    }
}

fn eligible(dict: &Dict<'_>) -> bool {
    unembedded(dict).is_some_and(|child| super::identity::declared_japan(dict, &child))
}

fn unsubset(name: &str) -> &str {
    name.split_once('+')
        .filter(|(tag, _)| tag.len() == 6 && tag.bytes().all(|b| b.is_ascii_uppercase()))
        .map_or(name, |(_, value)| value)
}

fn latin_host(
    resolve: impl Fn(&FontQuery) -> Option<(FontData, u32)>,
    builtin: impl Fn(&FontQuery) -> Option<(FontData, u32)>,
) -> Option<(FontData, u32)> {
    let latin = FontQuery::Standard(StandardFont::Helvetica);
    let host = resolve(&latin)?;
    if let Some((data, index)) = builtin(&latin)
        && host.1 == index
        && host.0.as_ref().as_ref() == data.as_ref().as_ref()
    {
        return None;
    }
    Some(host)
}

/// Resolve a carrier after the renderer has failed to load the original
/// program. Recheck the declared collection and the host face selection.
pub(crate) fn host_only(
    settings: &InterpreterSettings,
    dict: &Dict<'_>,
) -> Option<(FontData, u32)> {
    if !eligible(dict) {
        return None;
    }
    let child = dict
        .get::<Array<'_>>(b"DescendantFonts")?
        .iter::<Dict<'_>>()
        .next()?;
    let desc = child.get::<Dict<'_>>(b"FontDescriptor").unwrap_or_default();
    let name = dict.get::<Name<'_>>(b"BaseFont")?;
    let info = child.get::<Dict<'_>>(b"CIDSystemInfo")?;
    let request = FallbackFontQuery {
        post_script_name: Some(unsubset(name.as_str()).to_owned()),
        font_name: desc
            .get::<Name<'_>>(b"FontName")
            .map(|n| unsubset(n.as_str()).to_owned()),
        font_family: desc
            .get::<Name<'_>>(b"FontFamily")
            .map(|n| n.as_str().to_owned()),
        character_collection: Some(CharacterCollection {
            family: CidFamily::AdobeJapan1,
            supplement: info.get::<i32>(b"Supplement").unwrap_or(0),
        }),
        ..FallbackFontQuery::default()
    };
    let resolve = &settings.font_resolver;
    if resolve(&FontQuery::Fallback(request)).is_some() {
        return None;
    }
    latin_host(&**resolve, &*InterpreterSettings::default().font_resolver)
}

/// The resolver sees only a base name and collection. Do not guess when
/// resources sharing that name disagree about how their codes are mapped.
fn candidates(resources: &Dict<'_>) -> HashMap<String, Option<Mapping>> {
    let mut names = HashMap::new();
    if let Some(fonts) = resources.get::<Dict<'_>>(b"Font") {
        for (index, key) in fonts.keys().enumerate() {
            if index >= 4096 {
                return HashMap::new();
            }
            let Some(dict) = fonts.get::<Dict<'_>>(key.as_ref()) else {
                continue;
            };
            let Some(name) = dict.get::<Name<'_>>(b"BaseFont") else {
                continue;
            };
            let family = unsubset(name.as_str());
            if family.len() > 255 {
                continue;
            }
            let permitted = mapping(&dict);
            names
                .entry(family.to_owned())
                .and_modify(|previous| {
                    if *previous != permitted {
                        *previous = None;
                    }
                })
                .or_insert(permitted);
        }
    }
    names
}

pub(super) fn configure(settings: &mut InterpreterSettings, resources: &Dict<'_>) {
    let named = candidates(resources);
    let builtin = InterpreterSettings::default().font_resolver;
    let resolve = settings.font_resolver.clone();
    settings.font_resolver = Arc::new(move |query| match query {
        FontQuery::Standard(_) => builtin(query).or_else(|| resolve(query)),
        FontQuery::Fallback(request) => resolve(query).or_else(|| {
            let mapping = named.get(request.post_script_name.as_ref()?)?.as_ref()?;
            if let Mapping::Identity(family) = mapping
                && request.character_collection.as_ref()?.family != *family
            {
                return None;
            }
            let latin = FontQuery::Standard(StandardFont::Helvetica);
            resolve(&latin).or_else(|| builtin(&latin))
        }),
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use hayro_syntax::{content::UntypedIter, object::Object};

    fn resolve(family: CidFamily, extra: &str, native: bool, host: bool) -> Option<u32> {
        let data = format!(
            "<< /Font << /F << /Subtype /Type0 /BaseFont /Test /Encoding /Identity-H {extra} /DescendantFonts [ << /CIDSystemInfo << /Registry (Adobe) /Ordering (Japan1) >> >> ] >> >> >> probe"
        );
        let mut iter = UntypedIter::new(data.as_bytes());
        let op = iter.next().unwrap();
        let Some(Object::Dict(resources)) = op.operands().next() else {
            panic!("test resources required")
        };
        let mut settings = InterpreterSettings::default();
        let face: FontData = Arc::new(vec![0u8; 4]);
        settings.font_resolver = Arc::new(move |q| match q {
            FontQuery::Fallback(_) if native => Some((face.clone(), 1)),
            FontQuery::Standard(StandardFont::Helvetica) if host => Some((face.clone(), 2)),
            _ => None,
        });
        if family == CidFamily::AdobeJapan1 {
            let dict = resources
                .get::<Dict<'_>>(b"Font")
                .unwrap()
                .get::<Dict<'_>>(b"F")
                .unwrap();
            assert_eq!(
                host_only(&settings, &dict).is_some(),
                extra.is_empty() && !native && host
            );
        }
        configure(&mut settings, resources);
        let query = FallbackFontQuery {
            post_script_name: Some("Test".into()),
            character_collection: Some(CharacterCollection {
                family,
                supplement: 2,
            }),
            ..FallbackFontQuery::default()
        };
        (settings.font_resolver)(&FontQuery::Fallback(query)).map(|(_, index)| index)
    }

    #[test]
    fn missing_fonts_of_a_collection_use_the_host_or_builtin_carrier() {
        assert_eq!(resolve(CidFamily::AdobeJapan1, "", false, true), Some(2));
        assert_eq!(resolve(CidFamily::AdobeJapan1, "", true, true), Some(1));
        assert_eq!(resolve(CidFamily::AdobeGB1, "", false, true), None);
        // The built-in face has index 0.
        assert_eq!(resolve(CidFamily::AdobeJapan1, "", false, false), Some(0));
        assert_eq!(
            resolve(CidFamily::AdobeJapan1, "/ToUnicode << >>", false, true),
            Some(2)
        );
    }
}
