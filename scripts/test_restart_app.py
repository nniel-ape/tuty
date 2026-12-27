import errno
import importlib.util
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch


spec = importlib.util.spec_from_file_location(
    "restart_app", Path(__file__).with_name("restart-app.py")
)
restart_app = importlib.util.module_from_spec(spec)
spec.loader.exec_module(restart_app)


class InstallTest(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        root = Path(directory.name)
        self.source = root / "custom cargo target/Tuty.app"
        self.destination = root / "Applications/Tuty.app"
        self.destination.parent.mkdir()
        self.socket = root / "isolated control.sock"
        macos = self.source / "Contents/MacOS"
        macos.mkdir(parents=True)
        shutil.copyfile(Path(__file__).with_name("Tuty-Info.plist"), macos.parent / "Info.plist")
        for name in ("tuty-app", "tuty-session", "tuty"):
            (macos / name).write_text("new executable")
            (macos / name).chmod(0o755)
        resources = macos.parent / "Resources"
        resources.mkdir()
        (resources / "Plum.icns").write_text("new icon")

    def existing_bundle(self):
        shutil.copytree(self.source, self.destination)
        obsolete = self.destination / "Contents/obsolete"
        obsolete.touch()
        return obsolete

    def install(self):
        return restart_app.install_bundle(self.source, self.destination, self.socket)

    def test_build_rejects_applications_overlap_before_cargo_build(self):
        test_directory = self.destination.parent.parent
        alias = test_directory / "Applications alias"
        alias.symlink_to("/Applications", target_is_directory=True)
        cargo = test_directory / "cargo"
        cargo.write_text(
            '#!/bin/sh\n'
            'if [ "$1" = metadata ]; then printf "%s\\n" "$MOCK_METADATA"; exit 0; fi\n'
            'echo cargo-build-called >&2\n'
            'exit 9\n'
        )
        cargo.chmod(0o755)
        script = Path(__file__).with_name("build-app.sh").resolve()
        env = dict(os.environ, PATH=f"{test_directory}:{os.environ['PATH']}",
                   TMPDIR=str(test_directory))
        for target in (Path("/Applications"), alias, alias / "Tuty.app/debug"):
            with self.subTest(target=target):
                env["MOCK_METADATA"] = json.dumps({"target_directory": str(target)})
                result = subprocess.run(["sh", script], env=env, capture_output=True, text=True)
                self.assertEqual(result.returncode, 1)
                self.assertIn("Cargo target directory overlaps /Applications/Tuty.app", result.stderr)
                self.assertNotIn("cargo-build-called", result.stderr)
        env["MOCK_METADATA"] = json.dumps({"target_directory": str(self.source.parent)})
        result = subprocess.run(["sh", script], env=env, capture_output=True, text=True)
        self.assertEqual(result.returncode, 9)
        self.assertIn("cargo-build-called", result.stderr)

    def test_first_install_starts_from_installed_path_with_selected_profile(self):
        env = {"TUTY_SOCKET": str(self.socket), "TUTY_SETTINGS": "test settings",
               "TUTY_CONFIG": "test config"}
        metadata = json.dumps({"target_directory": str(self.source.parent)}).encode()
        with (patch.dict(os.environ, env, clear=True),
              patch.object(sys, "argv", ["restart-app.py", "--install"]),
              patch.object(restart_app, "INSTALLED_BUNDLE", self.destination),
              patch.object(restart_app, "owner", side_effect=[None, 42]),
              patch.object(restart_app, "executable_path",
                           return_value=self.destination / "Contents/MacOS/tuty-app"),
              patch.object(subprocess, "check_output", return_value=metadata) as cargo,
              patch.object(subprocess, "run") as run):
            restart_app.main()
        cargo.assert_called_once_with(["cargo", "metadata", "--locked", "--no-deps",
                                       "--format-version", "1"])
        run.assert_called_once_with(
            ["open", "-n", "--env", "TUTY_SETTINGS=test settings",
             "--env", "TUTY_CONFIG=test config", self.destination, "--args", "--socket",
             self.socket], check=True
        )
        self.assertTrue((self.destination / "Contents/MacOS/tuty").is_file())
        self.assertEqual(list(self.destination.parent.iterdir()), [self.destination])

    def test_refuses_socket_owner_from_another_bundle(self):
        executable = self.source / "Contents/MacOS/tuty-app"
        with (patch.dict(os.environ, {}, clear=True),
              patch.object(restart_app, "owner", return_value=43),
              patch.object(restart_app, "executable_path", return_value=executable),
              patch.object(subprocess, "run") as run,
              patch.object(os, "kill") as kill):
            with self.assertRaisesRegex(SystemExit, "Socket .* is owned by .*custom cargo target"):
                restart_app.launch_gui(self.destination, self.socket, 42, verify_executable=True)
        run.assert_called_once_with(
            ["open", "-n", self.destination, "--args", "--socket", self.socket], check=True
        )
        kill.assert_not_called()

    def test_update_replaces_bundle_after_quit(self):
        obsolete = self.existing_bundle()

        def quit_gui(path):
            self.assertEqual(path, self.socket)
            self.assertTrue(obsolete.exists())
            return 42

        with patch.object(restart_app, "quit_gui", side_effect=quit_gui):
            self.assertEqual(self.install(), 42)
        self.assertFalse(obsolete.exists())
        self.assertTrue((self.destination / "Contents/MacOS/tuty").is_file())
        self.assertEqual(list(self.destination.parent.iterdir()), [self.destination])

    def test_rejects_unrelated_and_symlink_destinations_before_quit(self):
        self.destination.mkdir()
        with patch.object(restart_app, "quit_gui") as quit_gui:
            with self.assertRaisesRegex(SystemExit, "Expected a Tuty app bundle"):
                self.install()
            self.destination.rmdir()
            self.destination.symlink_to(self.source)
            with self.assertRaises(SystemExit):
                self.install()
        self.assertTrue(self.destination.is_symlink())
        quit_gui.assert_not_called()

    def test_partial_copy_failure_leaves_previous_bundle_and_skips_quit(self):
        obsolete = self.existing_bundle()

        def fail_copy(source, staged, **kwargs):
            staged.mkdir()
            raise OSError("copy failed")

        with (patch.object(shutil, "copytree", side_effect=fail_copy),
              patch.object(restart_app, "quit_gui") as quit_gui):
            with self.assertRaisesRegex(SystemExit, "copy failed"):
                self.install()
        quit_gui.assert_not_called()
        self.assertTrue(obsolete.exists())
        self.assertEqual(list(self.destination.parent.iterdir()), [self.destination])

    def test_cancelled_quit_leaves_previous_bundle(self):
        obsolete = self.existing_bundle()
        with (patch.object(restart_app, "owner", return_value=42),
              patch.object(subprocess, "run") as run,
              patch.object(os, "kill") as kill,
              patch.object(restart_app.time, "monotonic", side_effect=[0, 60])):
            with self.assertRaisesRegex(SystemExit, "Quit canceled or timed out"):
                self.install()
        kill.assert_called_once_with(42, 0)
        self.assertEqual(run.call_args.args[0][:3], ["osascript", "-l", "JavaScript"])
        self.assertTrue(obsolete.exists())
        self.assertEqual(list(self.destination.parent.iterdir()), [self.destination])

    def test_permission_error_is_actionable(self):
        obsolete = self.existing_bundle()
        denied = PermissionError(errno.EACCES, "Permission denied")
        with (patch.object(tempfile, "mkdtemp", side_effect=denied),
              patch.object(restart_app, "quit_gui") as quit_gui):
            with self.assertRaisesRegex(SystemExit, "account with permission to write"):
                self.install()
        quit_gui.assert_not_called()
        self.assertTrue(obsolete.exists())


if __name__ == "__main__":
    unittest.main()
