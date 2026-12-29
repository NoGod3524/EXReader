// SPDX-License-Identifier: MIT
//! The `UCS2` CMaps of the Adobe collections name only the characters their
//! fonts have. The font reader splits any other code into single bytes, so
//! that each of them moves the pen on its own. Give those codes the missing
//! glyph, which the reader only looks up after every real mapping.

use std::sync::Arc;

use hayro_interpret::InterpreterSettings;
use hayro_interpret::hayro_cmap::{CMapName, load_embedded};

/// A CMap which adds missing glyphs to the original under an alias.
macro_rules! completed {
    ($name:literal, $ordering:literal) => {
        concat!(
            "/",
            $name,
            ".coded usecmap\n",
            "/CIDSystemInfo 3 dict dup begin /Registry (Adobe) def\n",
            "/Ordering (",
            $ordering,
            ") def /Supplement 0 def end def\n",
            "/CMapName /",
            $name,
            " def /WMode 0 def\n",
            "1 begincodespacerange <0000> <ffff> endcodespacerange\n",
            "1 beginnotdefrange <0000> <ffff> 0 endnotdefrange\n",
        )
        .as_bytes()
    };
}

fn resolve(name: CMapName<'_>) -> Option<&'static [u8]> {
    match name {
        CMapName::UniGbUcs2H => Some(completed!("UniGB-UCS2-H", "GB1")),
        CMapName::UniCnsUcs2H => Some(completed!("UniCNS-UCS2-H", "CNS1")),
        CMapName::UniJisUcs2H => Some(completed!("UniJIS-UCS2-H", "Japan1")),
        CMapName::UniKsUcs2H => Some(completed!("UniKS-UCS2-H", "Korea1")),
        CMapName::Custom(alias) => load_embedded(match alias {
            b"UniGB-UCS2-H.coded" => CMapName::UniGbUcs2H,
            b"UniCNS-UCS2-H.coded" => CMapName::UniCnsUcs2H,
            b"UniJIS-UCS2-H.coded" => CMapName::UniJisUcs2H,
            b"UniKS-UCS2-H.coded" => CMapName::UniKsUcs2H,
            _ => return None,
        }),
        _ => None,
    }
}

pub(crate) fn configure(settings: &mut InterpreterSettings) {
    let host = settings.cmap_resolver.clone();
    settings.cmap_resolver = Arc::new(move |name| resolve(name).or_else(|| host(name)));
}
