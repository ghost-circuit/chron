"""Collect notices for the complete versioned vendor tree, including native build inputs."""

from hashlib import sha256
import json
from pathlib import Path
import re
import tomllib

LICENSE_NAMES = ("license", "licence", "copying", "unlicense")
NOTICE_NAMES = LICENSE_NAMES + ("copyright", "notice", "thirdpartynotice", "authors")
GRANT = re.compile(
    r"Permission is hereby granted|Permission to use, copy, modify|"
    r"Redistribution and use in source and binary forms", re.IGNORECASE
)
COMMENTS = re.compile(r"/\*.*?\*/|(?:^[ \t]*//[^\n]*(?:\n|$))+", re.MULTILINE | re.DOTALL)


def checked_text(path, digest, *, allow_empty=False):
    if path.is_absolute() or path.resolve() != Path.cwd() / path:
        raise SystemExit(f"Unexpected notice path: {path}")
    data = path.read_bytes()
    if (not allow_empty and not data.strip()) or sha256(data).hexdigest() != digest:
        raise SystemExit(f"Empty or modified notice source: {path}")
    return data.decode("utf-8")


def notices(crate, package):
    checksums = json.loads((crate / ".cargo-checksum.json").read_bytes())
    if checksums["package"] != package["checksum"]:
        raise SystemExit(f"Vendor checksum differs from Cargo.lock for {crate}")
    files = checksums["files"]
    texts = {}
    embedded = {}
    for name, digest in sorted(files.items()):
        if Path(name).name.lower().startswith(NOTICE_NAMES):
            texts[name] = checked_text(crate / name, digest)
        elif Path(name).suffix in {".rs", ".c", ".h", ".inl"}:
            # Some bundled files have distinct terms, including inside the SQLCipher amalgamation.
            source = checked_text(crate / name, digest, allow_empty=True)
            grants = GRANT.findall(source)
            if not grants:
                continue
            blocks = [block for block in COMMENTS.findall(source) if GRANT.search(block)]
            if GRANT.findall("\n".join(blocks)) != grants:
                raise SystemExit(f"Unrecognized license block in {crate / name}")
            for block in blocks:
                embedded.setdefault(block, name)
    if embedded:
        texts["Embedded notices"] = "\n\n".join(f"{name}\n{block}" for block, name in embedded.items())

    if crate.name == "rsqlite-vfs-0.2.0":
        # The published crate omits the repository's MIT text at its recorded revision.
        # https://github.com/Spxg/sqlite-wasm-rs/blob/3d8318430bacd7d6a1aafdf5b5e54fb0fee8d451/LICENSE
        texts["LICENSE"] = checked_text(
            Path("packaging/licenses/rsqlite-vfs-0.2.0.txt"),
            "e1c1975c3474cce31722836f101a40ffaf1cc784e4d2f38ce3e77b9712934e78",
        )
    if package["name"] == "ring" and (not embedded or "LICENSE-other-bits" not in texts):
        raise SystemExit(f"Missing ISC notices in {crate}")
    if package["name"] == "sqlcipher-src":
        if not {"sqlcipher/LICENSE-sqlcipher", "sqlcipher/LICENSE-libtomcrypt"} <= texts.keys():
            raise SystemExit(f"Missing native licenses in {crate}")
        name = "sqlcipher/sqlite3.h"
        header = checked_text(crate / name, files[name])
        blessing, separator, _ = header.partition("\n**********")
        if not separator or "May you share freely" not in blessing:
            raise SystemExit(f"Missing SQLite blessing in {crate}")
        texts[name] = blessing.removeprefix("/*\n")

    if package["name"] == "r-efi" and "AUTHORS" in texts:
        return texts
    if not any(name.lower().startswith(LICENSE_NAMES) for name in texts):
        raise SystemExit(f"No license text for {crate}")
    return texts


packages = tomllib.loads(Path("Cargo.lock").read_text(encoding="utf-8"))["package"]
locked = {Path("vendor") / f"{p['name']}-{p['version']}": p for p in packages if "source" in p}
mismatch = locked.keys() ^ set(Path("vendor").iterdir())
if not locked or mismatch:
    raise SystemExit(f"Vendor tree differs from Cargo.lock: {sorted(mismatch)}")

print("Chron third-party notices\n")
print("This includes build dependencies and platform-specific code in the source RPM.")
for crate in sorted(locked):
    print(f"\n=== {crate.name} ===")
    for name, text in notices(crate, locked[crate]).items():
        print(f"\n--- {name} ---\n\n{text}")
