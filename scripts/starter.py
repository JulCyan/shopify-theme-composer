"""Compare the offline starter with Folio or rebuild it from an independent sample."""
import argparse
import hashlib
import io
from pathlib import Path
import zipfile

ROOT = Path(__file__).resolve().parents[1]
ASSETS = ROOT / "composer/internal/starter"
ARCHIVE = ASSETS / "folio.zip"


def render(source):
    out = io.BytesIO()
    with zipfile.ZipFile(out, "w") as bundle:
        for item in sorted(source.rglob("*")):
            if item.is_symlink():
                raise ValueError("starter does not allow links")
            if item.is_dir():
                continue
            name = item.relative_to(source).as_posix()
            if not item.is_file() or any(p.startswith(".") for p in Path(name).parts):
                raise ValueError("unexpected starter entry")
            entry = zipfile.ZipInfo(name)
            entry.create_system = 3
            entry.external_attr = 0o100644 << 16
            bundle.writestr(entry, item.read_bytes(), compress_type=zipfile.ZIP_DEFLATED, compresslevel=9)
    return out.getvalue()


def verify(source=ROOT / "theme", archive=ARCHIVE):
    # zlib can emit different encodings across releases. Compare each expanded member.
    members = {p.relative_to(source).as_posix(): p for p in source.rglob("*") if p.is_file()}
    with zipfile.ZipFile(archive) as z:
        if z.namelist() != sorted(members) or any(members[n].is_symlink() or members[n].read_bytes() != z.read(n)
                                                 for n in z.namelist()):
            raise ValueError("sample differs from the upstream starter")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--rebuild", type=Path, metavar="INDEPENDENT_FOLIO_THEME")
    args = parser.parse_args()
    if args.rebuild:
        origin = args.rebuild.resolve(strict=True)
        if origin.is_relative_to(ROOT):
            parser.error("never package a downstream working tree")
        data = render(origin)
        if ARCHIVE.exists():
            parser.error("generate in a fresh staging tree without an existing archive")
        ARCHIVE.write_bytes(data)
        verify(origin)
    else:
        verify()
    print("Folio SHA256", hashlib.sha256(ARCHIVE.read_bytes()).hexdigest())
