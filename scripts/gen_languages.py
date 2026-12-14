#!/usr/bin/env python3
"""Generate `crates/got-core/src/languages_data.rs` from GitHub Linguist.

Source data is GitHub Linguist's `lib/linguist/languages.yml` and
`lib/linguist/popular.yml` (MIT-licensed, https://github.com/github-linguist/linguist).

Usage:
    python3 scripts/gen_languages.py
    python3 scripts/gen_languages.py \\
        --languages-yml /path/to/languages.yml \\
        --popular-yml /path/to/popular.yml
"""

from __future__ import annotations

import argparse
from collections import defaultdict
import json
from pathlib import Path
import urllib.request
import yaml

LINGUIST_SHA = "ebda35ed17a8c60935e25f0a9845507b1417e479"
LINGUIST_BASE_URL = (
    f"https://raw.githubusercontent.com/github-linguist/linguist/{LINGUIST_SHA}/lib/linguist"
)

# Deterministic resolutions for well-known ambiguous extensions where static
# path-only lookup must pick one canonical Linguist language name.
EXT_OVERRIDES: dict[str, str] = {
    ".asc": "AsciiDoc",
    ".bas": "BASIC",
    ".bf": "Brainfuck",
    ".cfg": "INI",
    ".cgi": "Shell",
    ".cl": "Common Lisp",
    ".cls": "TeX",
    ".cp": "C++",
    ".cs": "C#",
    ".d": "D",
    ".ddl": "SQL",
    ".es": "JavaScript",
    ".ex": "Elixir",
    ".f": "Fortran",
    ".fcgi": "Shell",
    ".for": "Fortran",
    ".frag": "GLSL",
    ".fs": "F#",
    ".fx": "HLSL",
    ".gs": "JavaScript",
    ".h": "C",
    ".hh": "C++",
    ".inc": "PHP",
    ".jq": "jq",
    ".json": "JSON",
    ".l": "Lex",
    ".m": "Objective-C",
    ".md": "Markdown",
    ".ml": "OCaml",
    ".ms": "Roff",
    ".nb": "Wolfram Language",
    ".ncl": "Nickel",
    ".nu": "Nushell",
    ".odin": "Odin",
    ".pc": "pkg-config",
    ".php": "PHP",
    ".pkl": "Pkl",
    ".pl": "Perl",
    ".plist": "XML",
    ".pm": "Perl",
    ".prc": "SQL",
    ".pro": "Prolog",
    ".properties": "Java Properties",
    ".r": "R",
    ".rs": "Rust",
    ".sc": "Scala",
    ".scm": "Scheme",
    ".sql": "SQL",
    ".srt": "SubRip Text",
    ".ss": "Scheme",
    ".star": "Starlark",
    ".t": "Perl",
    ".tpl": "Go Template",
    ".ts": "TypeScript",
    ".tsp": "TypeSpec",
    ".tsx": "TypeScript",
    ".txt": "Text",
    ".typ": "Typst",
    ".v": "Verilog",
    ".vba": "VBA",
    ".vim": "Vim script",
    ".yaml": "YAML",
    ".yml": "YAML",
    ".yy": "Yacc",
}

FN_OVERRIDES: dict[str, str] = {
    ".eslintrc": "JSON",
    ".releaserc": "JSON",
    "hosts": "Hosts File",
}

TYPE_RANK: dict[str, int] = {
    "programming": 0,
    "markup": 1,
    "data": 2,
    "prose": 3,
}


def load_yaml(path_arg: str | None, default_name: str) -> object:
    if path_arg is not None:
        return yaml.safe_load(Path(path_arg).read_text(encoding="utf-8"))
    url = f"{LINGUIST_BASE_URL}/{default_name}"
    with urllib.request.urlopen(url) as resp:
        return yaml.safe_load(resp.read().decode("utf-8"))


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--languages-yml", help="Path to local Linguist languages.yml")
    parser.add_argument("--popular-yml", help="Path to local Linguist popular.yml")
    parser.add_argument(
        "--out",
        default="crates/got-core/src/languages_data.rs",
        help="Destination Rust source file",
    )
    args = parser.parse_args()

    languages = load_yaml(args.languages_yml, "languages.yml")
    popular = set(load_yaml(args.popular_yml, "popular.yml"))
    assert isinstance(languages, dict)

    ext_candidates: dict[str, list[tuple[str, bool, str]]] = defaultdict(list)
    fn_candidates: dict[str, list[tuple[str, str]]] = defaultdict(list)

    for name, info in languages.items():
        canonical = info.get("group", name)
        lang_type = info.get("type", "data")
        exts = info.get("extensions") or []
        for idx, ext in enumerate(exts):
            ext_candidates[ext.lower()].append((canonical, idx == 0, lang_type))
        for fn in info.get("filenames") or []:
            fn_candidates[fn.lower()].append((canonical, lang_type))

    fn_rows: list[tuple[str, str]] = []
    for fn in sorted(fn_candidates):
        if fn in FN_OVERRIDES:
            winner = FN_OVERRIDES[fn]
        else:
            ranked = sorted(
                fn_candidates[fn],
                key=lambda c: (
                    0 if c[0] in popular else 1,
                    TYPE_RANK.get(c[1], 9),
                    c[0],
                ),
            )
            winner = ranked[0][0]
        fn_rows.append((fn, winner))

    ext_rows: list[tuple[str, str]] = []
    for ext in sorted(ext_candidates):
        if ext in EXT_OVERRIDES:
            winner = EXT_OVERRIDES[ext]
        else:
            ranked = sorted(
                ext_candidates[ext],
                key=lambda c: (
                    0 if c[1] else 1,
                    0 if c[0] in popular else 1,
                    TYPE_RANK.get(c[2], 9),
                    c[0],
                ),
            )
            winner = ranked[0][0]
        ext_rows.append((ext, winner))

    # Validate that every override key actually existed in the Linguist snapshot.
    missing_exts = set(EXT_OVERRIDES) - set(ext_candidates)
    missing_fns = set(FN_OVERRIDES) - set(fn_candidates)
    if missing_exts or missing_fns:
        raise SystemExit(
            f"Override keys missing from Linguist data: exts={missing_exts}, fns={missing_fns}"
        )

    lines = [
        "// This file is auto-generated by scripts/gen_languages.py from GitHub",
        "// Linguist (MIT license, https://github.com/github-linguist/linguist)",
        f"// at commit {LINGUIST_SHA}.",
        "// Do not edit by hand; rerun `python3 scripts/gen_languages.py` to refresh.",
        "",
        "/// Lowercased exact filenames mapped to canonical Linguist language names,",
        "/// sorted lexicographically by key for binary search.",
        "pub const FILENAME_LANGUAGES: &[(&str, &str)] = &[",
    ]
    for fn, lang in fn_rows:
        lines.append(f"    ({json.dumps(fn)}, {json.dumps(lang)}),")
    lines.extend(
        [
            "];",
            "",
            "/// Lowercased file extensions (including leading `.`, both single and",
            "/// compound such as `.gradle.kts`) mapped to canonical Linguist language",
            "/// names, sorted lexicographically by key for binary search.",
            "pub const EXTENSION_LANGUAGES: &[(&str, &str)] = &[",
        ]
    )
    for ext, lang in ext_rows:
        lines.append(f"    ({json.dumps(ext)}, {json.dumps(lang)}),")
    lines.append("];")
    lines.append("")

    out_path = Path(args.out)
    out_path.write_text("\n".join(lines), encoding="utf-8")
    print(f"Wrote {out_path} ({len(fn_rows)} filenames, {len(ext_rows)} extensions)")


if __name__ == "__main__":
    main()
