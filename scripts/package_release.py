"""Build release archives from the current Git commit. Requires Python 3.11+."""

import argparse
from contextlib import contextmanager
import hashlib
from pathlib import Path, PurePosixPath
import re
import shutil
import struct
import subprocess
import tomllib
from uuid import uuid4
import zipfile

ROOT = Path(__file__).resolve().parents[1]
FFMPEG_URL = "https://github.com/GyanD/codexffmpeg/releases/download/9.1/ffmpeg-9.1-essentials_build.zip"
FFMPEG_SHA256 = "b9bbbb3acece000cbeec994f856649354e52c773807841e78908374b24d658fd"
DOCUMENTS = (
    "LICENSE", "TRADEMARK.md", "README.md", "CHANGELOG.md", "SECURITY.md",
    "CONTRIBUTING.md", "ROADMAP.md", "docs/DESIGN_PHILOSOPHY.md",
    "docs/PACKAGING.md", "docs/SOURCE.md", "docs/TESTING.md",
)
WINDOWS_FILES = (
    *DOCUMENTS,
    "docs/windows-badges.png",
    "assets/Za-Rust.png",
    "assets/Za-Rust.ico",
    "assets/fonts/OFL-BeVietnamPro.txt",
    "assets/fonts/OFL-Inter.txt",
    "ui/assets/emoji-map.json",
    "ui/assets/emoji-sprite.png",
    "ui/assets/emoji-sprite.webp",
    "ui/assets/emoji-noto-extra.json",
    "ui/assets/emoji-noto-extra.webp",
)


@contextmanager
def staging_dir(parent):
    parent = parent.resolve()
    parent.mkdir(exist_ok=True)
    stage = parent / f".stage-{uuid4().hex}"
    stage.mkdir()
    try:
        yield stage
    finally:
        if stage.resolve() != stage or stage.parent != parent:
            raise ValueError("Invalid staging path")
        shutil.rmtree(stage)


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def release_version(root, tag=None):
    manifest = tomllib.loads((root / "Cargo.toml").read_text(encoding="utf-8"))["package"]
    version = manifest["version"]
    if manifest["name"] != "za-rust" or not re.fullmatch(r"\d+\.\d+\.\d+(-rc\.\d+)?", version):
        raise ValueError("Unexpected project or release version")
    if tag is not None and tag != f"v{version}":
        raise ValueError(f"Expected tag v{version}, received {tag!r}")
    lock = tomllib.loads((root / "Cargo.lock").read_text(encoding="utf-8"))
    if [pkg["version"] for pkg in lock["package"] if pkg["name"] == "za-rust"] != [version]:
        raise ValueError("Update Cargo.lock to match Cargo.toml")
    heading = (root / "CHANGELOG.md").read_text(encoding="utf-8").partition("\n")[0]
    if heading != f"# Za-Rust v{version}":
        raise ValueError("Update CHANGELOG.md to match Cargo.toml")
    return version


def check_source(names):
    required = {"Cargo.toml", "Cargo.lock", "src/main.rs", "build.rs", *WINDOWS_FILES}
    missing = required.difference(names)
    if missing:
        raise ValueError(f"Missing source files: {sorted(missing)}")
    seen = set()
    for name in names:
        path = PurePosixPath(name.lower())
        if path in seen:
            raise ValueError(f"Duplicate Windows path in source archive: {name!r}")
        seen.add(path)
        if (
            path.is_absolute()
            or "\\" in name
            or ":" in name
            or set(path.parts) & {
                "..", ".git", "target", "recovery", "za-rust-data", "dist",
                "io.github.kingbone2006.zarust",
            }
            or path.name in {"session.json", "profiles.json", "latest.json", "cookies.json"}
            or path.name.startswith(".env")
            or ".sqlite" in path.name
            or path.suffix in {
                ".db", ".db-wal", ".db-shm", ".exe", ".dll", ".pdb", ".key", ".pem",
                ".pfx", ".p12", ".log", ".zip", ".bundle",
            }
        ):
            raise ValueError(f"Unexpected file in source archive: {name!r}")


def source_zip(path, version):
    prefix = f"Za-Rust-{version}/"
    commit = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=ROOT).strip()
    tracked = subprocess.check_output(
        ["git", "ls-tree", "-rz", "--name-only", commit.decode("ascii")], cwd=ROOT,
    ).decode("utf-8").split("\0")[:-1]
    check_source(tracked)
    subprocess.run(
        ["git", "-c", "core.autocrlf=false", "archive", "--format=zip", f"--prefix={prefix}",
         f"--output={path}", commit.decode("ascii")],
        cwd=ROOT, check=True,
    )
    with zipfile.ZipFile(path) as archive:
        files = [entry.filename for entry in archive.infolist() if not entry.is_dir()]
        if not all(name.startswith(prefix) for name in files):
            raise ValueError("Unexpected source prefix")
        if archive.comment != commit or sorted(files) != sorted(prefix + name for name in tracked):
            raise ValueError("Source archive does not match the selected Git commit")
        if archive.testzip() is not None:
            raise ValueError("Corrupt source archive")


def read_header(stream, layout):
    size = struct.calcsize(layout)
    data = stream.read(size)
    if len(data) != size:
        raise ValueError("Truncated Windows header")
    return struct.unpack(layout, data)


def check_windows_binary(path, icon):
    with path.open("rb") as stream:
        header = stream.read(64)
        if len(header) != 64 or header[:2] != b"MZ":
            raise ValueError("Expected a Windows executable")
        stream.seek(struct.unpack_from("<I", header, 60)[0])
        if stream.read(6) != b"PE\x00\x00\x64\x86":
            raise ValueError("Expected a Windows x64 executable")
        # COFF header after Signature and Machine, followed by 40-byte section headers.
        count, optional_size = read_header(stream, "<H12xH2x")
        stream.seek(optional_size, 1)
        for _ in range(count):
            name, length, offset = read_header(stream, "<8s8xII16x")
            if name.rstrip(b"\0") == b".rsrc":
                if offset + length > path.stat().st_size:
                    raise ValueError("Truncated Windows resources")
                stream.seek(offset)
                resources = stream.read(length)
                break
        else:
            raise ValueError("Missing Windows resources")

    # rc.exe stores the raw image payload of each ICO frame as an RT_ICON resource.
    data = icon.read_bytes()
    if len(data) < 6:
        raise ValueError("Invalid Windows icon")
    reserved, kind, frames = struct.unpack_from("<HHH", data)
    if reserved != 0 or kind != 1 or not frames or 6 + frames * 16 > len(data):
        raise ValueError("Invalid Windows icon")
    sizes = set()
    for index in range(frames):
        w, h, length, offset = struct.unpack_from("<BB6xII", data, 6 + index * 16)
        if w != h or not length or offset + length > len(data):
            raise ValueError("Invalid icon frame")
        if data[offset:offset + length] not in resources:
            raise ValueError(f"Missing Za-Rust icon at {w or 256}px")
        sizes.add(w or 256)
    if not {16, 24, 32, 48, 64, 128, 256}.issubset(sizes):
        raise ValueError("Missing Windows icon sizes")


def add_media_tools(output, archive_path):
    if digest(archive_path) != FFMPEG_SHA256:
        raise ValueError("FFmpeg SHA-256 mismatch")
    with zipfile.ZipFile(archive_path) as source:
        entries = {
            "bin/ffmpeg.exe": {"ffmpeg.exe"},
            "bin/ffprobe.exe": {"ffprobe.exe"},
            "bin/FFMPEG-LICENSE.txt": {"license", "license.txt"},
        }
        for dest, allowed in entries.items():
            matches = [member for member in source.infolist()
                       if PurePosixPath(member.filename).name.lower() in allowed and member.file_size]
            if len(matches) != 1:
                raise ValueError(f"Expected exactly one {dest} in the FFmpeg archive")
            with source.open(matches[0]) as reader, output.open(dest, "w") as writer:
                shutil.copyfileobj(reader, writer)
    output.writestr("bin/FFMPEG-SOURCE.txt", f"{FFMPEG_URL}\nhttps://ffmpeg.org/releases/ffmpeg-9.1.tar.xz\n")


def windows_zip(path, ffmpeg):
    binary = ROOT / "target/release/za-rust.exe"
    check_windows_binary(binary, ROOT / "assets/Za-Rust.ico")
    with zipfile.ZipFile(path, "w", zipfile.ZIP_DEFLATED, compresslevel=6) as output:
        output.write(binary, "Za-Rust.exe")
        for name in WINDOWS_FILES:
            output.write(ROOT / name, name)
        add_media_tools(output, ffmpeg)
    with zipfile.ZipFile(path) as archive:
        if archive.testzip() is not None:
            raise ValueError("Corrupt Windows archive")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--tag", help="Reject a version mismatch before packaging")
    parser.add_argument("--ffmpeg", type=Path, help="Include the Windows x64 build using this FFmpeg ZIP")
    args = parser.parse_args()
    version = release_version(ROOT, args.tag)
    subprocess.run(["git", "diff", "--exit-code", "--quiet", "HEAD", "--"], cwd=ROOT, check=True)
    dist = ROOT / "dist"
    with staging_dir(dist) as stage:
        files = [stage / f"Za-Rust-{version}-source.zip"]
        source_zip(files[0], version)
        if args.ffmpeg is not None:
            files.append(stage / f"Za-Rust-{version}-windows-x64.zip")
            windows_zip(files[-1], args.ffmpeg)
        checksums = stage / "SHA256SUMS.txt"
        checksums.write_text("".join(f"{digest(path)}  {path.name}\n" for path in files),
                             encoding="ascii", newline="\n")
        for path in [*files, checksums]:
            path.replace(dist / path.name)
            print(dist / path.name)


if __name__ == "__main__":
    main()
