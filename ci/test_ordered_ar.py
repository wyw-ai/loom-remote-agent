from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory
import unittest

from ordered_ar import archive


class OrderedArchiveTest(unittest.TestCase):
    def test_directory_order_and_batch_boundaries_do_not_change_archive(self):
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            files = [root / f"native-module-object-{i}.o" for i in range(5)]
            for i, file in enumerate(files):
                file.write_bytes(bytes([i]) * (3 + i))
            first, second = root / "first.a", root / "second.a"
            archive(["cqD", first, *files])
            archive(["sD", first])
            archive(["cqD", second, files[4], files[1]])
            archive(["cqD", second, files[2], files[0], files[3]])
            archive(["sD", second])
            self.assertEqual(first.read_bytes(), second.read_bytes())
            members = subprocess.check_output(["ar", "t", second], text=True).splitlines()
            self.assertEqual(members, [file.name for file in files])

    def test_never_drop_duplicate_object_names(self):
        with TemporaryDirectory() as tmp:
            root = Path(tmp)
            obj, other, out = root / "b.o", root / "a.o", root / "ambiguous.a"
            obj.write_bytes(b"one")
            other.write_bytes(b"two")
            archive(["cqD", out, obj, other, obj])
            before = out.read_bytes()
            with self.assertRaises(ValueError):
                archive(["sD", out])
            self.assertEqual(out.read_bytes(), before)
