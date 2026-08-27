"""网盘空间扫描与自动清理（删除为永久操作，务必先出计划再确认）。"""

from __future__ import annotations

import re
from typing import Any

from .quark import QuarkClient, QuarkError


DEFAULT_SAFE_DIRS = ["safeSaved"]
DEFAULT_KEEP_FREE = 1 * 1024 * 1024 * 1024  # 保留 1GB 空闲


def is_safe_name(name: str, safe_names: list[str]) -> bool:
    if name.startswith("quark-dl-"):
        return True
    return name in safe_names


def scan_root(client: QuarkClient, safe_names: list[str]) -> dict[str, Any]:
    """扫描根目录，统计每个顶层项目的大小，并给出清理计划。"""
    root_items = client.list_files("0", page=1, size=100)
    items = []
    total_used = 0
    for item in root_items:
        entry = {
            "fid": item["fid"],
            "name": item["name"],
            "is_dir": item["is_dir"],
            "size": item.get("size") or 0,
            "safe": is_safe_name(item["name"], safe_names),
        }
        if item["is_dir"]:
            entry["size"] = client.folder_size(item["fid"])
        total_used += entry["size"]
        items.append(entry)
    return {"items": items, "total_used": total_used}


def build_cleanup_plan(
    items: list[dict[str, Any]],
    *,
    safe_names: list[str],
    total_capacity: int,
    total_used: int,
    keep_free: int,
) -> dict[str, Any]:
    free = max(0, total_capacity - total_used)
    needed = max(0, keep_free - free)
    candidates = [
        it
        for it in items
        if not is_safe_name(it["name"], safe_names) and it["size"] > 0
    ]
    # 优先删大目录，其次删大文件
    candidates.sort(key=lambda it: (not it["is_dir"], -it["size"]))
    deletions = []
    freed = 0
    for it in candidates:
        if freed >= needed:
            break
        deletions.append(
            {"fid": it["fid"], "name": it["name"], "size": it["size"], "is_dir": it["is_dir"]}
        )
        freed += it["size"]
    return {
        "total_capacity": total_capacity,
        "total_used": total_used,
        "free": free,
        "keep_free": keep_free,
        "needed": needed,
        "enough": needed <= 0,
        "deletions": deletions,
        "freed": freed,
    }


def execute_cleanup(client: QuarkClient, deletions: list[dict[str, Any]]) -> dict[str, Any]:
    if not deletions:
        return {"deleted": [], "freed": 0}
    fids = [d["fid"] for d in deletions]
    client.delete_files(fids)
    return {"deleted": deletions, "freed": sum(d["size"] for d in deletions)}
