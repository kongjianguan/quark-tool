from __future__ import annotations

import json
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from app import main


class WatchHistoryTest(unittest.TestCase):
    def setUp(self) -> None:
        self.temp_dir = tempfile.TemporaryDirectory()
        self.history_path = Path(self.temp_dir.name) / "watch_history.json"
        self.file_patch = patch.object(main, "HISTORY_FILE", self.history_path)
        self.file_patch.start()

    def tearDown(self) -> None:
        self.file_patch.stop()
        self.temp_dir.cleanup()

    def request(self, **overrides: object) -> main.WatchHistoryRequest:
        values: dict[str, object] = {
            "fid": "episode-1",
            "name": "第一集.mkv",
            "size": 1024,
            "kind": "video",
            "pwd_id": "share-a",
            "folder_path": [main.HistoryPathItem(fid="folder-1", name="第一季")],
            "position": 10,
            "duration": 100,
        }
        values.update(overrides)
        return main.WatchHistoryRequest(**values)

    def test_upsert_deduplicates_by_share_and_file(self) -> None:
        with patch.object(main.time, "time", side_effect=[100.0, 200.0]):
            first = main.upsert_history_item(self.request())
            second = main.upsert_history_item(self.request(position=55, duration=0, name="更新后的名称"))

        self.assertEqual(first["position"], 10.0)
        self.assertEqual(second["position"], 55.0)
        self.assertEqual(second["duration"], 100.0)
        self.assertEqual(second["name"], "更新后的名称")
        items = main.load_history_items()
        self.assertEqual(len(items), 1)
        self.assertEqual(items[0]["updated_at"], 200.0)

    def test_history_is_scoped_by_share(self) -> None:
        with patch.object(main.time, "time", side_effect=[100.0, 200.0]):
            main.upsert_history_item(self.request())
            main.upsert_history_item(self.request(pwd_id="share-b", position=20))

        self.assertEqual(len(main.load_history_items()), 2)
        self.assertTrue(main.delete_history_item("episode-1", "share-a"))
        remaining = main.load_history_items()
        self.assertEqual(len(remaining), 1)
        self.assertEqual(remaining[0]["pwd_id"], "share-b")

    def test_corrupt_entries_are_ignored(self) -> None:
        self.history_path.write_text(
            json.dumps(
                {
                    "items": [
                        {"fid": "valid", "name": "valid.mkv", "position": "bad", "size": "bad"},
                        {"fid": "../outside", "name": "invalid.mkv"},
                    ]
                }
            ),
            encoding="utf-8",
        )

        items = main.load_history_items()

        self.assertEqual(len(items), 1)
        self.assertEqual(items[0]["fid"], "valid")
        self.assertEqual(items[0]["position"], 0.0)
        self.assertEqual(items[0]["size"], 0)

    def test_clear_history_removes_only_history_file(self) -> None:
        main.upsert_history_item(self.request())
        main.clear_history_items()

        self.assertFalse(self.history_path.exists())
        self.assertEqual(main.load_history_items(), [])


if __name__ == "__main__":
    unittest.main()
