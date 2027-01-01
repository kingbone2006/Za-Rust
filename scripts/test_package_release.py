import re
import struct
import unittest
from pathlib import Path
from unittest.mock import patch
import zipfile

import package_release as package


class ReleaseTests(unittest.TestCase):
    def setUp(self):
        self.root = self.enterContext(package.staging_dir(package.ROOT / "target"))

    def test_release_version_matches_manifest_and_tag(self):
        version = package.release_version(package.ROOT)
        self.assertEqual(package.release_version(package.ROOT, f"v{version}"), version)
        with self.assertRaisesRegex(ValueError, "Expected tag"):
            package.release_version(package.ROOT, "v0.0.0-wrong")

    def test_mismatched_lockfile_is_rejected(self):
        (self.root / "Cargo.toml").write_text('[package]\nname="za-rust"\nversion="1.0.1"\n')
        (self.root / "Cargo.lock").write_text('[[package]]\nname="za-rust"\nversion="1.0.0"\n')
        with self.assertRaisesRegex(ValueError, "Cargo.lock"):
            package.release_version(self.root)

    def test_embedded_changelog_must_match_the_release_version(self):
        (self.root / "Cargo.toml").write_text('[package]\nname="za-rust"\nversion="1.0.1"\n')
        (self.root / "Cargo.lock").write_text('[[package]]\nname="za-rust"\nversion="1.0.1"\n')
        (self.root / "CHANGELOG.md").write_text("# Za-Rust v1.0.0\n")
        with self.assertRaisesRegex(ValueError, "CHANGELOG.md"):
            package.release_version(self.root)
        (self.root / "CHANGELOG.md").write_text("# Za-Rust v1.0.1\n")
        self.assertEqual(package.release_version(self.root), "1.0.1")

    def test_source_names_must_be_unique_when_extracted_on_windows(self):
        files = ["Cargo.toml", "Cargo.lock", "build.rs", "src/main.rs", *package.WINDOWS_FILES]
        for duplicate in ["src/main.rs", "Src/Main.rs", "ASSETS/ZA-RUST.PNG"]:
            with self.subTest(duplicate=duplicate), self.assertRaisesRegex(ValueError, "Duplicate"):
                package.check_source([*files, duplicate])

    def test_source_cannot_contain_personal_or_binary_files(self):
        files = ["Cargo.toml", "Cargo.lock", "build.rs", "src/main.rs", *package.WINDOWS_FILES]
        package.check_source(files)
        for name in (
            "target/build", "recovery/notes.md", "Za-Rust-Data/history", "profiles.json",
            "cache/session.json", ".env.local", "image.sqlite-wal", "secrets.pem",
            "io.github.kingbone2006.ZaRust/notes", "cookies.json", "db/chat.db-wal",
            "identity.pfx", "history.bundle", "C:/personal", "file:extra",
            "bin/Za-Rust.EXE", "../nested", "/absolute", "data\\logs", "latest.json",
        ):
            with self.subTest(name=name), self.assertRaisesRegex(ValueError, "Unexpected file"):
                package.check_source([*files, name])
        with self.assertRaisesRegex(ValueError, "Missing source"):
            package.check_source([name for name in files if name != "LICENSE"])

    def test_readme_links_and_images_ship_in_windows_package(self):
        readme = (package.ROOT / "README.md").read_text(encoding="utf-8")
        links = re.findall(r"\]\(([^)]+)\)", readme) + re.findall(r'<img [^>]*src="([^"]+)"', readme)
        self.assertIn("docs/windows-badges.png", links)
        for link in links:
            if "://" not in link and not link.startswith("#"):
                self.assertIn(link.split("#")[0], package.WINDOWS_FILES)

    @staticmethod
    def windows_fixture(resources):
        dos = b"MZ" + bytes(58) + struct.pack("<I", 64)
        header = struct.pack("<4sHH16x", b"PE\0\0", 0x8664, 1)
        section = struct.pack("<8s8xII16x", b".rsrc", len(resources), 64 + 24 + 40)
        return dos + header + section + resources

    def test_binary_must_target_x64(self):
        path = self.root / "sample"
        for header in (b"", b"MZ", b"MZ" + bytes(64)):
            path.write_bytes(header)
            with self.assertRaises(ValueError):
                package.check_windows_binary(path, package.ROOT / "assets/Za-Rust.ico")
        for arch in (0x014C, 0xAA64):
            path.write_bytes(b"MZ" + bytes(58) + struct.pack("<I4sH", 64, b"PE\0\0", arch))
            with self.assertRaisesRegex(ValueError, "x64"):
                package.check_windows_binary(path, package.ROOT / "assets/Za-Rust.ico")

    def test_truncated_pe_is_rejected(self):
        path = self.root / "sample"
        binary = self.windows_fixture(b"resource")
        for end in (70, 100, len(binary) - 1):
            path.write_bytes(binary[:end])
            with self.assertRaisesRegex(ValueError, "Truncated Windows"):
                package.check_windows_binary(path, package.ROOT / "assets/Za-Rust.ico")

    def test_all_icon_sizes_must_be_embedded_as_resources(self):
        path = self.root / "sample"
        icon = package.ROOT / "assets/Za-Rust.ico"
        data = icon.read_bytes()
        path.write_bytes(self.windows_fixture(data))
        package.check_windows_binary(path, icon)
        # Even if the correct icon data appears elsewhere in the file, the last
        # frame in the resource section must match the release assets.
        path.write_bytes(self.windows_fixture(data[:-1]) + data)
        with self.assertRaisesRegex(ValueError, "Missing Za-Rust icon"):
            package.check_windows_binary(path, icon)

    def test_unverified_media_tools_are_rejected(self):
        path = self.root / "untrusted.zip"
        path.write_bytes(b"unexpected content")
        with self.assertRaisesRegex(ValueError, "SHA-256"):
            package.add_media_tools(None, path)

    def media_fixture(self, license_file):
        archive = self.root / "media.zip"
        with zipfile.ZipFile(archive, "w") as media:
            for name in ("ffmpeg.exe", "ffprobe.exe", "other.bin"):
                media.writestr(f"package/bin/{name}", name)
            if license_file:
                media.writestr("package/LICENSE", "test license")
        return archive

    def test_media_license_is_required(self):
        media = self.media_fixture(False)
        with patch.object(package, "FFMPEG_SHA256", package.digest(media)):
            with zipfile.ZipFile(self.root / "out.zip", "w") as output:
                with self.assertRaisesRegex(ValueError, "LICENSE"):
                    package.add_media_tools(output, media)

    def test_only_selected_files_enter_the_windows_zip(self):
        media = self.media_fixture(True)
        path = self.root / "out.zip"
        binary = self.root / "target/release/za-rust.exe"
        binary.parent.mkdir(parents=True)
        binary.write_bytes(self.windows_fixture((package.ROOT / "assets/Za-Rust.ico").read_bytes()))
        for name in package.WINDOWS_FILES:
            original = package.ROOT / name
            dest = self.root / name
            dest.parent.mkdir(parents=True, exist_ok=True)
            dest.write_bytes(original.read_bytes())
        (self.root / "session.json").write_text("should not appear in output")
        with patch.object(package, "FFMPEG_SHA256", package.digest(media)), patch.object(package, "ROOT", self.root):
            package.windows_zip(path, media)
        with zipfile.ZipFile(path) as release:
            self.assertCountEqual(release.namelist(), [
                "Za-Rust.exe", *package.WINDOWS_FILES, "bin/ffmpeg.exe", "bin/ffprobe.exe",
                "bin/FFMPEG-LICENSE.txt", "bin/FFMPEG-SOURCE.txt",
            ])
            self.assertEqual(release.read("bin/FFMPEG-LICENSE.txt"), b"test license")
            self.assertEqual(release.read("Za-Rust.exe"), binary.read_bytes())


if __name__ == "__main__":
    unittest.main()
