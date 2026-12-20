import hashlib
import importlib.util
import io
from pathlib import Path
import sys
import tarfile
import tempfile
import unittest
from unittest import mock

spec = importlib.util.spec_from_file_location(
    "native_tools", Path(__file__).with_name("install-native-tools.py")
)
tools = importlib.util.module_from_spec(spec)
sys.modules[spec.name] = tools
spec.loader.exec_module(tools)


class NativeToolTests(unittest.TestCase):
    def definition(self, data, kind="executable"):
        return {
            "url": "https://github.com/example/tool/releases/download/1/tool",
            "sha256": hashlib.sha256(data).hexdigest(),
            "format": kind,
            "member": "tool/bin/tool",
        }

    def archive(self, members):
        buffer = io.BytesIO()
        with tarfile.open(fileobj=buffer, mode="w:gz") as archive:
            for member, data in members:
                archive.addfile(member, io.BytesIO(data) if member.isfile() else None)
        return buffer.getvalue()

    def regular(self, name, data):
        member = tarfile.TarInfo(name)
        member.size = len(data)
        return member, data

    def elf_fixture(self, elf_class=2, endian=1, machine=62):
        header = bytearray(64)
        header[0:4] = b"\x7fELF"
        header[4] = elf_class
        header[5] = endian
        header[18:20] = machine.to_bytes(2, "little")
        return bytes(header) + b"offline fixture"

    def fetcher(self, data):
        return lambda _, destination: destination.write_bytes(data)

    def test_pinned_executable_is_private_and_not_run(self):
        data = self.elf_fixture()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            executable = tools.install_tool("tool", self.definition(data), root, self.fetcher(data))
            self.assertEqual(executable.read_bytes(), data)
            self.assertEqual(executable.stat().st_mode & 0o777, 0o755)
            self.assertEqual(executable.parent.stat().st_mode & 0o777, 0o700)
            with self.assertRaises(FileExistsError):
                tools.install_tool("tool", self.definition(data), root, self.fetcher(data))

    def test_hash_mismatch_never_creates_executable(self):
        data = self.elf_fixture()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            with self.assertRaisesRegex(ValueError, "SHA256 mismatch"):
                tools.install_tool("tool", self.definition(data), root, self.fetcher(data + b"tampered"))
            self.assertFalse((root / "tool/tool").exists())

    def test_tar_extracts_only_expected_executable(self):
        executable = self.elf_fixture()
        data = self.archive([self.regular("tool/bin/tool", executable), self.regular("tool/readme", b"text")])
        with tempfile.TemporaryDirectory() as directory:
            path = tools.install_tool("tool", self.definition(data, "tar.gz"), Path(directory), self.fetcher(data))
            self.assertEqual(path.read_bytes(), executable)
            self.assertFalse((path.parent / "tool/readme").exists())

    def test_wrong_architecture_or_truncated_elf_is_rejected(self):
        cases = (
            ("aarch64", self.elf_fixture(machine=183)),
            ("elf32", self.elf_fixture(elf_class=1, machine=3)),
            ("big-endian", self.elf_fixture(endian=2, machine=62)),
            ("truncated", b"\x7fELF\x02\x01" + b"\x00" * 10),
        )
        for label, bad in cases:
            with self.subTest(label=label), tempfile.TemporaryDirectory() as directory:
                root = Path(directory)
                with self.assertRaisesRegex(ValueError, "x86_64 ELF"):
                    tools.install_tool("tool", self.definition(bad), root, self.fetcher(bad))
                self.assertFalse((root / "tool/tool").exists())

    def test_host_platform_requires_linux_x86_64(self):
        with mock.patch.object(tools.sys, "platform", "linux"), \
                mock.patch.object(tools.platform, "machine", return_value="x86_64"):
            tools.validate_host_platform()
        for plat, arch in (("linux", "aarch64"), ("darwin", "x86_64"), ("win32", "AMD64")):
            with self.subTest(plat=plat, arch=arch), \
                    mock.patch.object(tools.sys, "platform", plat), \
                    mock.patch.object(tools.platform, "machine", return_value=arch), \
                    self.assertRaisesRegex(ValueError, "Linux x86_64"):
                tools.validate_host_platform()

    def test_traversal_absolute_and_backslash_paths_fail(self):
        for name in ("../escape", "/escape", "tool/../escape", "tool\\escape"):
            with self.subTest(name=name):
                member, _ = self.regular(name, b"x")
                with self.assertRaises(ValueError):
                    tools.safe_member(member)

    def test_links_and_special_files_fail(self):
        for kind in (tarfile.SYMTYPE, tarfile.LNKTYPE, tarfile.FIFOTYPE, tarfile.CHRTYPE):
            with self.subTest(kind=kind):
                member = tarfile.TarInfo("tool/link")
                member.type = kind
                member.linkname = "../escape"
                with self.assertRaises(ValueError):
                    tools.safe_member(member)

    def test_duplicate_selected_member_fails(self):
        data = self.archive([self.regular("tool/bin/tool", b"one"), self.regular("tool/bin/tool", b"two")])
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory, "archive.tar.gz")
            path.write_bytes(data)
            with self.assertRaisesRegex(ValueError, "duplicate"):
                tools.archive_executable(path, "tool/bin/tool")

    def test_missing_selected_member_fails(self):
        data = self.archive([self.regular("tool/readme", b"text")])
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory, "archive.tar.gz")
            path.write_bytes(data)
            with self.assertRaisesRegex(ValueError, "missing"):
                tools.archive_executable(path, "tool/bin/tool")

    def test_symlink_destination_fails_without_touching_target(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "owned").mkdir()
            (root / "link").symlink_to(root / "owned", target_is_directory=True)
            with self.assertRaisesRegex(ValueError, "symlink"):
                tools.private_directory(root / "link")
            self.assertEqual(list((root / "owned").iterdir()), [])

    def test_symlink_ancestor_fails_before_creating_child(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "owned").mkdir()
            (root / "alias").symlink_to(root / "owned", target_is_directory=True)
            with self.assertRaisesRegex(ValueError, "symlink"):
                tools.private_directory(root / "alias/new-tools")
            self.assertFalse((root / "owned/new-tools").exists())

    def test_every_redirect_is_checked_before_following(self):
        request = tools.urllib.request.Request("https://github.com/tool")
        redirect = tools.CheckedRedirects()
        for url in ("http://github.com/hop", "https://example.com/hop", "https://user@github.com/hop"):
            with self.subTest(url=url), self.assertRaises(ValueError):
                redirect.redirect_request(request, None, 302, "Found", {}, url)
        accepted = redirect.redirect_request(request, None, 302, "Found", {}, "https://release-assets.githubusercontent.com/tool")
        self.assertEqual(accepted.full_url, "https://release-assets.githubusercontent.com/tool")

    def test_https_release_url_is_required(self):
        for url in ("http://github.com/tool", "https://example.com/tool", "https://user@github.com/tool", "https://github.com:444/tool"):
            with self.subTest(url=url), self.assertRaises(ValueError):
                tools.checked_url(url)
        self.assertEqual(tools.checked_url("https://github.com/tool"), "https://github.com/tool")


if __name__ == "__main__":
    unittest.main()
