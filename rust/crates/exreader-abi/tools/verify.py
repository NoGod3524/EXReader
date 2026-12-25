# SPDX-License-Identifier: MIT
"""Check header layouts, prototypes, DLL exports and actual Windows consumers.

Run in an MSVC x64 developer shell after cargo build --locked -p exreader-abi.
Only consumer programs are compiled. No C SDK implementation is required.
"""
import os
import re
import subprocess
import sys
from pathlib import Path

from generate import CRATE, ROOT, headers

TESTS = ROOT / "tests"
FIX = TESTS / "fixtures"
TARGET = ROOT / "rust/target"
BIN = TARGET / "debug"
OUT = TARGET / "abi-consumers"
PREAMBLE = """#include <stddef.h>
#include <stdint.h>
#include <stdio.h>
#include <exreader.h>
#include <exr/dictionary.h>
#include <exr/opds.h>
#include <exr/reflow.h>
"""
RAW = (CRATE / "src/raw.rs").read_text(encoding="utf-8")
CONTRACTS = (CRATE / "src/contracts.rs").read_text(encoding="utf-8")


def run(*args, capture=False):
    return subprocess.run(args, cwd=OUT, text=True, errors="replace",
                          stdout=subprocess.PIPE if capture else None, check=True).stdout


def compile_consumer(path, link=True):
    cpp = path.suffix == ".cpp"
    standard = ["/std:c++17", "/EHsc"] if cpp else ["/std:c11"]
    name = path.parent.name if path.stem == "check" else path.stem
    exe = OUT / (name + ".exe")
    args = ["cl", "/nologo", "/utf-8", "/MD", *standard, f"/I{ROOT / 'include'}",
            path, f"/Fo{exe.with_suffix('.obj')}", f"/Fe{exe}"]
    if not cpp:
        # Match the enabled Rust document backends in feature-sensitive hosts.
        args.extend(["/DEXR_ENABLE_PDF_CRYPTO=1", "/DEXR_ENABLE_PDF_JPX=1"])
    if link:
        args += ["/link", BIN / "exreader_abi.dll.lib"]
    run(*args)
    return exe


def structs():
    for name, body in re.findall(r"pub struct (exr_\w+) \{(.*?)\n\}", RAW, re.S):
        if "_unused:" in body:
            continue
        fields = re.findall(r"^    pub (\w+):", body, re.M)
        if not fields:
            raise ValueError(f"No public fields for {name}")
        yield name, body, fields


def layout():
    c = [PREAMBLE, "int main(void) {"]
    rust = ['#[allow(dead_code)]', f'#[path = "{(CRATE / "src/raw.rs").as_posix()}"]',
            "mod raw;", "use raw::*;", "fn main() {"]
    nstructs = nfields = 0
    # Compile all original prefix static assertions, including consumer
    # declarations outside this batch. This object is never linked.
    run("cl", "/nologo", "/utf-8", "/MD", "/std:c11", "/c", f"/I{ROOT / 'include'}",
        TESTS / "test_abi.c", f"/Fo{OUT / 'prefixes.obj'}")

    def measure(key, cm, rm):
        c.append(f'printf("{key}=%zu\\n", (size_t)({cm}));')
        rust.append(f'println!("{key}={{}}", {rm});')

    for name, _, fields in structs():
        nstructs += 1
        measure(name, f"sizeof({name})", f"size_of::<{name}>()")
        measure(name + ".align", f"_Alignof({name})", f"align_of::<{name}>()")
        for field in fields:
            nfields += 1
            measure(f"{name}.{field}", f"offsetof({name}, {field.removesuffix('_')})",
                    f"std::mem::offset_of!({name}, {field})")
    c.append("return 0;}")
    rust.append("}")
    cpath = OUT / "layout_c.c"
    cpath.write_text("\n".join(c), encoding="utf-8")
    rpath = OUT / "layout_rust.rs"
    rpath.write_text("\n".join(rust), encoding="utf-8")
    cvalues = run(compile_consumer(cpath, False), capture=True).splitlines()
    run("rustc", "--edition=2024", rpath)
    rvalues = run(OUT / "layout_rust.exe", capture=True).splitlines()
    if cvalues != rvalues:
        raise ValueError(f"Layout mismatch: {set(cvalues) ^ set(rvalues)}")
    print(f"Matched C sizes and alignments for {nstructs} records, {nfields} field offsets")


def c_type(ty):
    if not ty:
        return "void"
    ty = ty.strip().removeprefix("::std::os::raw::")
    if ty.startswith("["):
        dimensions = ""
        while ty.startswith("["):
            ty, size = ty[1:-1].rsplit("; ", 1)
            dimensions += f"[{int(size.removesuffix('usize'))}]"
        return c_type(ty) + dimensions
    if ty.startswith("*const "):
        return c_type(ty[7:]) + " const *"
    if ty.startswith("*mut "):
        return c_type(ty[5:]) + " *"
    if ty.startswith("exr_"):
        return ty
    return {"c_void": "void", "c_char": "char", "c_int": "int",
            "c_uint": "unsigned int", "c_uchar": "unsigned char", "usize": "size_t",
            "u64": "uint64_t", "i64": "int64_t", "i32": "int32_t", "u32": "uint32_t",
            "f32": "float", "f64": "double", "u8": "uint8_t", "c_longlong": "long long"}[ty]


def signatures():
    # Compare Rust parameter types with the platform C++ compiler's independent
    # view of each C declaration. Pointer-level const qualifiers are preserved.
    cpp = [PREAMBLE, "#include <type_traits>"]
    fn = r'unsafe extern "C" fn\((.*?)\)(?: -> ([^,;>]+))?'
    opt = r"::std::option::Option<\s*" + fn + r",?\s*>"
    api = re.findall(r"pub type (exr_\w+) =\s*" + fn + ";", CONTRACTS, re.S)
    aliases = re.findall(r"pub type (exr_\w+) =\s*" + opt + ";", RAW, re.S)
    fields = [(f"decltype({name}::{field})", args, result) for name, body, _ in structs()
              for field, args, result in re.findall(r"pub (\w+): " + opt, body, re.S)]
    expected = set().union(*headers().values())
    if {i[0] for i in api} != expected or len(fields) + len(aliases) != RAW.count('unsafe extern "C" fn('):
        raise ValueError("Incomplete function or callback declarations")
    for actual, args, result in [(f"decltype(&{n})", a, r) for n, a, r in api] + aliases + fields:
        params = ", ".join(c_type(a.split(":", 1)[1]) for a in args.split(",") if a.strip())
        ty = f"{c_type(result)} (*)({params})"
        cpp.append(f'static_assert(std::is_same_v<{actual}, {ty}>, "{actual}");')
    checked_fields = len(fields)
    for record, body, _ in structs():
        for field, ty in re.findall(r"^    pub (\w+): (.*)$", body, re.M):
            if ty.startswith("::std::option::Option<"):
                continue  # direct callback, checked above
            actual = f"decltype({record}::{field.removesuffix('_')})"
            expected_type = c_type(ty.rstrip(","))
            cpp.append(f'static_assert(std::is_same_v<{actual}, {expected_type}>, "{actual}");')
            checked_fields += 1
    cpp.append("int main(){return 0;}")
    path = OUT / "signatures.cpp"
    path.write_text("\n".join(cpp), encoding="utf-8")
    run(compile_consumer(path, False))
    print(f"Matched {len(api)} declarations and {len(aliases)+len(fields)} callback signatures, {checked_fields} field types")


def registered_modules(path):
    """Walk file modules starting at the crate root. Ignore detached work in progress."""
    yield path
    root = path.parent if path.stem in ("lib", "mod") else path.with_suffix("")
    marker = r'^\s*(?:#\[path\s*=\s*"([^"]+)"\]\s*)?(?:pub(?:\([^)]*\))?\s+)?mod\s+(\w+)\s*;'
    for override, name in re.findall(marker, path.read_text(encoding="utf-8"), re.M):
        child = path.parent / override if override else root / f"{name}.rs"
        yield from registered_modules(child if child.exists() else root / name / "mod.rs")


def exports():
    groups = headers()
    symbols = run("dumpbin", "/nologo", "/exports", BIN / "exreader_abi.dll", capture=True)
    actual = set(re.findall(r"^\s*\d+\s+\w+\s+\w+\s+(exr_\w+)", symbols, re.M))
    implementations = set()
    for path in registered_modules(CRATE / "src/lib.rs"):
        text = path.read_text(encoding="utf-8")
        implementations.update(re.findall(r'pub unsafe extern "C" fn (exr_\w+)\(', text))
    expected = set().union(*groups.values())
    if actual != implementations or actual - expected:
        raise ValueError(f"Export mismatch: {actual ^ implementations}, unknown {actual - expected}")
    for name, names in groups.items():
        print(f"{name:<20} {len(names & actual):3} / {len(names)}")
    print(f"{len(actual)} of {len(expected)} exported")
    return actual


def static_consumer():
    run("cl", "/nologo", "/std:c11", "/utf-8", "/MD", "/DEXR_STATIC",
        f"/I{ROOT / 'include'}", TESTS / "test_viewport.c", "/Fe:viewport_static.exe",
        "/Fo:viewport_static.obj", "/link", BIN / "exreader_abi.lib", "userenv.lib",
        "ws2_32.lib", "bcrypt.lib", "ntdll.lib", "advapi32.lib", "shell32.lib")
    run(OUT / "viewport_static.exe")


NOARG = "abi page_annotations pdf_ocg_sigs pdf_form_dynamic pdf_appearance pdf_ap_synthesis".split()
ONE = ("alpha_source fixed_pdf mask_functions mask_scope native_inks pdf_ccitt pdf_fastpath "
       "pdf_groupcs pdf_hybrid pdf_intent pdf_matte pdf_shading pdf_shading_mesh "
       "pdf_shading_mesh7 pdf_streaming zero_opacity").split()
REVISIONS = "pdf_markup pdf_metadata_write pdf_type3 pdf_write".split()
PDF_CALLS = {
    **{k: [()] for k in NOARG},
    **{k: [(FIX,)] for k in ONE},
    **{k: [(OUT,)] for k in REVISIONS},
    "blend": [(FIX / "pdf-blend",)], "pdf_color": [(OUT, FIX)],
    "reader_layer": [(FIX / "pdf-page-view.pdf",)],
    "pdf_navigation": [(FIX / "pdf-reader-links.pdf",)],
    "pdf_parity": [(FIX / "fonts/primary.ttf", FIX / "fonts/fallback.ttf")],
    "pdf_crypto": [(FIX / "pdf-crypto",)],
    "ot_variation": [(FIX / "fonts",)], "shaping": [(FIX / "shaping",)],
}


def corpus():
    """Run all supported original public PDF and shaping hosts, including known discrepancies."""
    failed = []
    for name, commands in PDF_CALLS.items():
        exe = compile_consumer(TESTS / f"test_{name}.c")
        for args in commands:
            result = subprocess.run([exe, *args], cwd=OUT)
            print(f"{name}: {result.returncode}", flush=True)
            if result.returncode:
                failed.append(name)
    print(f"Passed {len(PDF_CALLS)-len(failed)}/{len(PDF_CALLS)} native consumers")
    if failed:
        raise SystemExit(f"Consumer failures: {failed}")


def consumers():
    calls = {
        "canvas_cmyk": [()], "image_formats": [(FIX / "images",)],
        "hyphen": [()], "hyphen_replacements": [()], "font_path": [(FIX,)],
        "fixed": [()], "fixed_text": [()], "viewport": [()], "opds": [()],
        "annotation": [()], "anchor": [(FIX,)], "html_raw": [()], "rtf_fallback": [()],
        "export_xml": [()], "mobi": [(FIX,)], "convert_component": [(FIX, OUT)],
        "sevenz": [(FIX, group) for group in ("codecs", "safety", "source")],
    }
    for name in ("abi", "page_annotations", "pdf_ocg_sigs", "pdf_hybrid",
                 "pdf_shading_mesh", "pdf_streaming", "pdf_crypto", "reader_layer",
                 "pdf_metadata_write", "pdf_write", "pdf_form_dynamic", "pdf_navigation"):
        calls[name] = PDF_CALLS[name]
    checks = [(TESTS / f"test_{k}.c", args) for k, args in calls.items()]
    checks += [(TESTS / "bounded_txt_scan/check.c", [()]),
               (TESTS / "txt_anchor_resolve/check.c", [()]),
               (CRATE / "tests/engine.cpp", [(FIX,)]),
               (CRATE / "tests/edit_consumer.cpp", [(OUT / "edit.docx",)]),
               (CRATE / "tests/sdk_extended.cpp", [(FIX, OUT)]),
               (CRATE / "tests/consumer.cpp", [(FIX, TESTS / "cfi-vectors.tsv")])]
    failures = []
    imports = set()

    def check(*args):
        try:
            run(*args)
        except subprocess.CalledProcessError as exc:
            failures.append((Path(args[0]).name, *args[1:], exc.returncode))

    for path, commands in checks:
        exe = compile_consumer(path)
        for args in commands:
            check(exe, *args)
        imports.update(re.findall(r"\bexr_\w+", run("dumpbin", "/imports", exe, capture=True)))
    deep = compile_consumer(TESTS / "test_pdf_deepening.c")
    for group in ("search", "scan", "encryption", "contracts", "coordinates"):
        check(sys.executable, "-B", TESTS / "pdf_deepening_inputs.py",
              "--probe", deep, "--fixtures", FIX, "--group", group)
    imports.update(re.findall(r"\bexr_\w+", run("dumpbin", "/imports", deep, capture=True)))
    probe = compile_consumer(TESTS / "dictionary_probe.c")
    for group in ("stardict", "dictzip", "contracts", "dictd"):
        check(sys.executable, "-B", TESTS / "check_dictionary.py", probe, group)
    imports.update(re.findall(r"\bexr_\w+", run("dumpbin", "/imports", probe, capture=True)))
    print("Symbols imported by consumers:", len(imports))
    print("Outside consumer imports:", sorted(exports() - imports))
    if failures:
        raise SystemExit(f"Consumer failures: {failures}")


if __name__ == "__main__":
    OUT.mkdir(parents=True, exist_ok=True)
    os.environ.update(TEMP=str(OUT), TMP=str(OUT), TMPDIR=str(OUT),
                      PATH=str(BIN) + os.pathsep + os.environ["PATH"])
    for task in sys.argv[1:] or ["signatures", "layout", "static", "consumers"]:
        {"layout": layout, "signatures": signatures, "exports": exports,
         "static": static_consumer, "corpus": corpus, "consumers": consumers}[task]()
