#!/usr/bin/env python3
"""Builds assets/assets.db from assets/BinData/*.json atomically and streams table-by-table to keep RAM low."""

import hashlib
import json
import math
import os
import re
import sqlite3
import sys
import time
from collections import defaultdict

SCHEMA_VERSION = "3"
SPATIAL_CELL_SIZE = 5000.0
_TERMINAL_NODE_TYPES = {"QuestSucceed", "QuestFailed", "Finish", "Fail"}
_INT6_RE = re.compile(r"\b\d{6,}\b")
_COND_NOISE_KEYS = ("Guid", "FlowGuid", "ActionGuid", "ActionId", "TidContent", "TidTip")

NON_SPAWNABLE_ITEM_TYPES = {
    "AdviseItem",
    "Audio",
    "AudioBox",
    "Chair",
    "Chair2",
    "CustomAoiEditor",
    "DaemonHack",
    "DollGrabShowcase",
    "EntityBatchRefresh",
    "EntityList",
    "EntityPackage",
    "ExhibitBase",
    "FollowDecorationChair",
    "Furniture",
    "FurnitureSlot",
    "LevelPlay",
    "LevelPlay2",
    "Monitor",
    "PerformanceOptimizer",
    "Position",
    "RefreshGroup",
    "RenderSpecifiedRange",
    "RenderSpecifiedRange2",
    "SceneItemStateHint",
    "SceneText",
    "Spline",
    "SplineFX",
    "SplineRange",
    "StreamingSourcePoint",
    "TimeScheduleManagerEntity",
    "VarManager",
    "WuWaGoEntity",
}

SPAWNABLE_CUSTOM_TYPES = {
    "ClientTrigger",
    "EnrichmentArea",
    "LocationSafety",
}

TREASURE_OR_DESTRUCTIBLE_TYPES = {
    "TreasureBox", "HookTreasureBox", "VisionTreasureBox",
    "Destructible", "DestructibleWithHook", "DestructibleExploreInteractor",
}

KV_INT_TABLES = [
    ("Damage", "Id"),
    ("BaseProperty", "Id"),
    ("TrailPhantomProp", "Id"),
    ("ModelConfigPreload", "Id"),
    ("Condition", "Id"),
    ("ConditionGroup", "Id"),
    ("PassiveSkill", "Id"),
    ("DropPackage", "Id"),
    ("DropGroup", "UnitId"),
]

KV_STR_TABLES = [
    ("Flow", "Id"),
    ("AiStateMachineConfig", "Id"),
    ("FlowState", "StateKey"),
]

DEDICATED_HANDLED_PREFIXES = (
    "LevelEntityConfig_", "LevelEntityConfig.",
    "TemplateConfig.", "Buff.", "EntitySkillPreload.",
    "QuestNodeData.", "LevelPlayNodeData.",
    "FlowState.", "Flow.", "AiStateMachineConfig.",
    "Damage.", "BaseProperty.", "TrailPhantomProp.",
    "ModelConfigPreload.", "Condition.", "ConditionGroup.",
    "PassiveSkill.", "DropPackage.", "DropGroup.",
    "EntityOwnerData.", "ChildEntityOwnerData.",
)


def cell_coord(coord: float):
    if not math.isfinite(coord):
        return None
    scaled = math.floor(coord / SPATIAL_CELL_SIZE)
    if scaled < -1_000_000.0 or scaled > 1_000_000.0:
        return None
    return int(scaled)


def is_spawnable_blueprint_name(bp: str) -> bool:
    return (
        "Monster" in bp
        or "Animal" in bp
        or "npc" in bp.lower()
        or "Treasure" in bp
        or "Teleport" in bp
        or "AirWall" in bp
    )


def compute_spawnable(bp_type: str, bp_map: dict, tpl_reward_flags: dict) -> int:
    bp = bp_map.get(bp_type)
    if bp is not None:
        logic, etype = bp
        if logic in ("Monster", "Animal", "Npc", "Vision", "Vehicle", "SimpleCombat"):
            return 1
        if logic == "Custom":
            return 1 if etype in SPAWNABLE_CUSTOM_TYPES else 0
        if logic == "Item":
            if etype not in NON_SPAWNABLE_ITEM_TYPES:
                return 1
            has_rw_or_tb = tpl_reward_flags.get(bp_type)
            if has_rw_or_tb is not None:
                has_rw, has_tb = has_rw_or_tb
                if etype in TREASURE_OR_DESTRUCTIBLE_TYPES:
                    return 1 if (has_rw or has_tb) else 0
                if has_rw and "Treasure" in bp_type:
                    return 1
            return 0
        return 0
    return 1 if is_spawnable_blueprint_name(bp_type) else 0


def iter_json_array_stream(path: str, read_size: int = 4 * 1024 * 1024):
    """Stream top-level JSON array elements with O(N) cursor movement to keep peak RAM low."""
    dec = json.JSONDecoder()
    buf = ""
    pos = 0
    eof = False
    started = False
    with open(path, "r", encoding="utf-8") as f:
        while True:
            n = len(buf)
            while pos < n and buf[pos] in " \t\r\n":
                pos += 1
            if n - pos < (read_size // 2) and not eof:
                buf = buf[pos:]
                pos = 0
                more = f.read(read_size)
                if more:
                    buf += more
                else:
                    eof = True
                n = len(buf)
                while pos < n and buf[pos] in " \t\r\n":
                    pos += 1
            if not started:
                if pos >= n or buf[pos] != "[":
                    raise ValueError(f"Expected top-level JSON array '[' in {path}")
                pos += 1
                started = True
                continue
            if pos >= n:
                if eof:
                    break
                continue
            ch = buf[pos]
            if ch == "]":
                break
            if ch == ",":
                pos += 1
                continue
            while True:
                try:
                    obj, end_idx = dec.raw_decode(buf, pos)
                    pos = end_idx
                    yield obj
                    break
                except json.JSONDecodeError:
                    if eof:
                        raise
                    buf = buf[pos:]
                    pos = 0
                    more = f.read(read_size)
                    if more:
                        buf += more
                    else:
                        eof = True


def _get_cond_type(data: dict) -> str:
    cond = data.get("Condition")
    if isinstance(cond, dict):
        ctype = cond.get("Type")
        if ctype is not None:
            return str(ctype)
    return ""


def _strip_cond_noise(obj):
    if isinstance(obj, dict):
        return tuple(
            sorted(
                (k, _strip_cond_noise(v))
                for k, v in obj.items()
                if k not in _COND_NOISE_KEYS
            )
        )
    if isinstance(obj, list):
        return tuple(_strip_cond_noise(x) for x in obj)
    return obj


def _extract_owner_twin_features(dlist: list[dict], owner_id: int):
    flows: set[tuple] = set()
    tids: set[str] = set()
    descs: set[str] = set()
    ints: set[str] = set()
    full_cond_items = []
    owner_str = str(owner_id)

    def walk_flows(val) -> None:
        if isinstance(val, dict):
            fl = val.get("FlowListName")
            if isinstance(fl, str) and fl:
                flows.add((fl, val.get("FlowId"), val.get("StateId")))
            for v in val.values():
                walk_flows(v)
        elif isinstance(val, list):
            for item in val:
                walk_flows(item)

    for d in dlist:
        walk_flows(d)
        tt = d.get("TidTip")
        if isinstance(tt, str) and tt:
            tids.add(tt)
        ds = d.get("Desc")
        if isinstance(ds, str) and ds:
            descs.add(ds)
        for m in _INT6_RE.findall(json.dumps(d, ensure_ascii=False)):
            if m != owner_str:
                ints.add(m)
        full_cond_items.append(
            (
                int(d["Id"]),
                int(d.get("ParentNodeId") or 0),
                str(d.get("Type") or ""),
                _strip_cond_noise(d.get("Condition")),
            )
        )
    return flows, tids, descs, ints, frozenset(full_cond_items)


def _compute_twin_mappings(
    kind: int, rows: list[dict], bindata_dir: str | None = None
) -> list[tuple[int, int, int]]:
    """Find content-verified Pure-DFS, RecallConfig, and LP template-clone twin owners."""
    owner_skel: dict[int, list[tuple[int, int, str, str]]] = defaultdict(list)
    for entry in rows:
        k = str(entry.get("Key", ""))
        us = k.find("_")
        if us <= 0:
            continue
        try:
            owner_id = int(k[:us])
        except ValueError:
            continue
        data = entry.get("Data")
        if not isinstance(data, dict) or "Id" not in data:
            continue
        owner_skel[owner_id].append(
            (
                int(data["Id"]),
                int(data.get("ParentNodeId") or 0),
                str(data.get("Type") or ""),
                _get_cond_type(data),
            )
        )

    sig_groups: dict[frozenset, list[int]] = defaultdict(list)
    owner_flags: dict[int, tuple[bool, bool, int]] = {}
    owner_strict_dfs: set[int] = set()
    for oid, skel in owner_skel.items():
        nids = [x[0] for x in skel]
        if len(nids) != len(set(nids)):
            continue
        by_pos = {nid: idx for idx, (nid, _, _, _) in enumerate(skel)}
        by_type = {nid: ntype for nid, _, ntype, _ in skel}
        children: dict[int, list[int]] = defaultdict(list)
        for nid, pid, _, _ in skel:
            if pid > 0 and pid in by_pos:
                children[pid].append(nid)
        multi_seqs = [
            pid
            for pid, kids in children.items()
            if by_type[pid] == "Sequence" and len(kids) >= 2
        ]
        if not multi_seqs:
            continue

        sz: dict[int, int] = {}
        vis: set[int] = set()

        def get_sz(u: int) -> int:
            if u in sz:
                return sz[u]
            if u in vis:
                return 0
            vis.add(u)
            total = 1 + sum(get_sz(c) for c in children.get(u, ()))
            vis.remove(u)
            sz[u] = total
            return total

        for nid in by_pos:
            get_sz(nid)

        dfs_breaks = sum(
            1
            for nid, pid, _, _ in skel
            if pid > 0
            and pid in by_pos
            and not (by_pos[pid] < by_pos[nid] < by_pos[pid] + sz[pid])
        )
        term_bad = False
        has_terminal = False
        any_seq_non_id = False
        for pid in multi_seqs:
            seen_t = False
            non_t = []
            for c in children[pid]:
                if by_type[c] in _TERMINAL_NODE_TYPES:
                    has_terminal = True
                    seen_t = True
                elif seen_t:
                    term_bad = True
                    break
                else:
                    non_t.append(c)
            if len(non_t) > 1 and non_t != sorted(non_t):
                any_seq_non_id = True
            if term_bad:
                break

        any_parent_non_id = any(
            len(kids) >= 2 and kids != sorted(kids)
            for pid, kids in children.items()
            if pid > 0 and pid in by_pos
        )
        is_strict_dfs = dfs_breaks == 0 and not term_bad and any_parent_non_id
        is_genuine_pure = (
            is_strict_dfs
            and has_terminal
            and any_seq_non_id
        )
        is_broken = dfs_breaks > 0 or term_bad
        if is_genuine_pure or is_broken:
            owner_flags[oid] = (is_genuine_pure, is_broken, len(skel))
            sig_groups[frozenset(skel)].append(oid)
        if is_strict_dfs:
            owner_strict_dfs.add(oid)

    candidate_groups: list[tuple[list[int], list[int]]] = []
    candidate_oids: set[int] = set()
    matched_broken: set[int] = set()
    recall_twins: list[tuple[int, int, int]] = []
    if bindata_dir:
        recall_path = os.path.join(bindata_dir, "RecallConfig.json")
        if os.path.exists(recall_path):
            with open(recall_path, "r", encoding="utf-8") as rf:
                recall_rows = json.load(rf)
            field_name = "RecallQuests" if kind == 0 else "RecallLevels"
            recall_map: dict[int, list[int]] = defaultdict(list)
            for rr in recall_rows:
                for rk, orig_id in (rr.get(field_name) or {}).items():
                    try:
                        rid = int(rk)
                        oid = int(orig_id)
                    except (TypeError, ValueError):
                        continue
                    if rid > 0 and oid > 0 and rid != oid:
                        recall_map[oid].append(rid)
            for oid, rids in recall_map.items():
                oskel = owner_skel.get(oid)
                if not oskel:
                    continue
                opairs = {(x[0], x[1]) for x in oskel}
                min_inter = 3 if len(oskel) >= 10 else 2
                best_cand = None
                for rid in sorted(set(rids)):
                    if rid not in owner_strict_dfs or rid not in owner_skel:
                        continue
                    inter = sum(1 for x in owner_skel[rid] if (x[0], x[1]) in opairs)
                    if inter >= min_inter:
                        cand = (inter, -rid, rid)
                        if best_cand is None or cand > best_cand:
                            best_cand = cand
                if best_cand is not None:
                    recall_twins.append((kind, oid, best_cand[2]))
                    matched_broken.add(oid)
    for oids in sig_groups.values():
        if len(oids) < 2:
            continue
        pures = sorted(o for o in oids if owner_flags[o][0])
        brokens = sorted(o for o in oids if owner_flags[o][1])
        if pures and brokens:
            candidate_groups.append((brokens, pures))
            matched_broken.update(brokens)
            candidate_oids.update(pures)
            candidate_oids.update(brokens)

    del sig_groups

    # Subset Pure-DFS twins (e.g. Replay copies missing open-world treasure chest Actions):
    pure_skel_sets: dict[int, set[tuple[int, int, str, str]]] = {}
    pure_inv: dict[tuple[int, int, str, str], list[int]] = defaultdict(list)
    for oid, skel in owner_skel.items():
        flags = owner_flags.get(oid)
        if flags and flags[0] and flags[2] >= 10:
            sset = set(skel)
            pure_skel_sets[oid] = sset
            for item in sset:
                if item[0] >= 10:
                    pure_inv[item].append(oid)

    subset_cands: list[tuple[int, list[int]]] = []
    for boid, skel in owner_skel.items():
        if boid in matched_broken:
            continue
        flags = owner_flags.get(boid)
        if not flags or not flags[1] or flags[2] < 15:
            continue
        bset = set(skel)
        hit_cnts: dict[int, int] = defaultdict(int)
        for item in bset:
            if item[0] >= 10 and item in pure_inv:
                for poid in pure_inv[item]:
                    hit_cnts[poid] += 1
        scored_pures = []
        for poid in hit_cnts:
            pset = pure_skel_sets[poid]
            inter = len(bset & pset)
            union = len(bset | pset)
            if inter >= 10 and inter * 100 >= union * 85:
                scored_pures.append((inter * 1000 // union, inter, -poid, poid))
        if scored_pures:
            scored_pures.sort(reverse=True)
            top_pures = [x[3] for x in scored_pures]
            subset_cands.append((boid, top_pures))
            candidate_oids.add(boid)
            candidate_oids.update(top_pures)

    lp_template_twins: list[tuple[int, int, int]] = []
    if kind == 1:
        lp_pure_sets: dict[int, set[tuple[int, int, str, str]]] = {}
        lp_inv: dict[tuple[int, int, str, str], list[int]] = defaultdict(list)
        for oid, skel in owner_skel.items():
            flags = owner_flags.get(oid)
            if flags and flags[0] and flags[2] >= 4:
                sset = set(skel)
                lp_pure_sets[oid] = sset
                for item in sset:
                    if item[1] > 0:
                        lp_inv[item].append(oid)
        for boid, skel in owner_skel.items():
            if boid in matched_broken:
                continue
            flags = owner_flags.get(boid)
            if not flags or not flags[1] or flags[2] < 4:
                continue
            bset = set(skel)
            hits: dict[int, int] = defaultdict(int)
            for item in bset:
                if item[1] > 0 and item in lp_inv:
                    for poid in lp_inv[item]:
                        if poid != boid:
                            hits[poid] += 1
            best_lp = None
            for poid, hcnt in hits.items():
                if hcnt < 3:
                    continue
                pset = lp_pure_sets[poid]
                inter = len(bset & pset)
                union = len(bset | pset)
                if inter >= 4 and inter * 100 >= union * 70:
                    score = (inter * 1000 // union, inter, -poid, poid)
                    if best_lp is None or score > best_lp:
                        best_lp = score
            if best_lp is not None:
                lp_template_twins.append((kind, boid, best_lp[3]))
                matched_broken.add(boid)

    del pure_skel_sets, pure_inv, owner_skel
    if not candidate_groups and not subset_cands and not recall_twins and not lp_template_twins:
        return []

    candidate_nodes: dict[int, list[dict]] = defaultdict(list)
    for entry in rows:
        k = str(entry.get("Key", ""))
        us = k.find("_")
        if us <= 0:
            continue
        try:
            owner_id = int(k[:us])
        except ValueError:
            continue
        if owner_id not in candidate_oids:
            continue
        data = entry.get("Data")
        if isinstance(data, dict) and "Id" in data:
            candidate_nodes[owner_id].append(data)

    features = {
        oid: _extract_owner_twin_features(dlist, oid)
        for oid, dlist in candidate_nodes.items()
    }
    del candidate_nodes

    twins: list[tuple[int, int, int]] = list(recall_twins) + list(lp_template_twins)
    for brokens, pures in candidate_groups:
        for b in brokens:
            if b not in features:
                continue
            fb, tb, db_, ib, cond_b = features[b]
            node_cnt_b = owner_flags[b][2]
            for p in pures:
                if p not in features:
                    continue
                fp, tp, dp, ip, cond_p = features[p]
                # Never match owners with completely disjoint non-empty Flow sets.
                if fb and fp and not (fb & fp):
                    continue
                if (
                    cond_b == cond_p
                    or bool(fb & fp)
                    or bool(tb & tp)
                    or (bool(db_ & dp) and len(ib & ip) >= 1)
                    or (node_cnt_b >= 10 and len(ib & ip) >= 2)
                ):
                    twins.append((kind, b, p))
                    break

    for b, pures in subset_cands:
        if b not in features:
            continue
        fb, tb, db_, ib, _ = features[b]
        for p in pures:
            if p not in features:
                continue
            fp, tp, dp, ip, _ = features[p]
            if fb and fp and not (fb & fp):
                continue
            if (fb & fp) or len(ib & ip) >= 3:
                twins.append((kind, b, p))
                break
    return twins


def write_version_manifest(db_path: str, version: str) -> None:
    st = os.stat(db_path)
    h = hashlib.sha256()
    with open(db_path, "rb") as f:
        for chunk in iter(lambda: f.read(1024 * 1024), b""):
            h.update(chunk)
    version_path = os.path.join(os.path.dirname(db_path) or ".", "assets.version.json")
    tmp_ver = version_path + ".tmp"
    payload = {
        "version": version,
        "sha256": h.hexdigest(),
        "size": st.st_size,
        "mtime_ns": st.st_mtime_ns,
    }
    with open(tmp_ver, "w", encoding="utf-8") as f:
        json.dump(payload, f, indent=2)
        f.write("\n")
    os.replace(tmp_ver, version_path)


def collect_bindata_stamps(bindata_dir: str) -> dict[str, tuple[int, int]]:
    stamps = {}
    for entry in os.scandir(bindata_dir):
        if not entry.is_file():
            continue
        name = entry.name
        if name.startswith("._") or not name.endswith(".json"):
            continue
        st = entry.stat()
        stamps[name[:-5]] = (int(st.st_mtime_ns), int(st.st_size))
    return stamps


def _matches_prebuilt_version_stamp(db_path: str) -> bool:
    """Keep prebuilt release assets.db when sibling assets.version.json matches size and mtime/sha256."""
    import hashlib
    import json

    version_path = os.path.join(os.path.dirname(db_path) or ".", "assets.version.json")
    if not os.path.isfile(version_path):
        return False
    try:
        with open(version_path, "r", encoding="utf-8") as f:
            meta = json.load(f)
        st = os.stat(db_path)
        expected_size = meta.get("size")
        if not isinstance(expected_size, int) or expected_size != st.st_size:
            return False
        expected_mtime_ns = meta.get("mtime_ns")
        if isinstance(expected_mtime_ns, int) and expected_mtime_ns == st.st_mtime_ns:
            return True
        expected_sha = meta.get("sha256")
        if not isinstance(expected_sha, str) or len(expected_sha) != 64:
            return False
        h = hashlib.sha256()
        with open(db_path, "rb") as f:
            for chunk in iter(lambda: f.read(1024 * 1024), b""):
                h.update(chunk)
        return h.hexdigest().lower() == expected_sha.lower()
    except Exception:
        return False


def is_db_fresh(db_path: str, bindata_dir: str) -> bool:
    if not os.path.exists(db_path) or os.path.getsize(db_path) < 4096:
        return False
    try:
        conn = sqlite3.connect(f"file:{db_path}?mode=ro", uri=True)
        cur = conn.cursor()
        cur.execute("SELECT v FROM _meta WHERE k='schema_version'")
        row = cur.fetchone()
        if not row or row[0] != SCHEMA_VERSION:
            conn.close()
            return False
        if _matches_prebuilt_version_stamp(db_path):
            conn.close()
            return True
        cur.execute("SELECT name, mtime_ns, size FROM _file_stamps")
        db_stamps = {r[0]: (int(r[1]), int(r[2])) for r in cur.fetchall()}
        conn.close()
        cur_stamps = collect_bindata_stamps(bindata_dir)
        return db_stamps == cur_stamps
    except Exception:
        return False


def build_db(bindata_dir: str, out_path: str) -> None:
    t0 = time.time()
    tmp_path = out_path + ".tmp"
    if os.path.exists(tmp_path):
        os.remove(tmp_path)

    conn = sqlite3.connect(tmp_path)
    conn.execute("PRAGMA journal_mode=OFF")
    conn.execute("PRAGMA synchronous=OFF")
    conn.execute("PRAGMA temp_store=MEMORY")
    conn.execute("PRAGMA cache_size=-32768")

    conn.executescript("""
        CREATE TABLE _meta (k TEXT PRIMARY KEY, v TEXT NOT NULL);
        CREATE TABLE _file_stamps (name TEXT PRIMARY KEY, mtime_ns INTEGER NOT NULL, size INTEGER NOT NULL);

        CREATE TABLE level_entities (
            idx INTEGER PRIMARY KEY,
            entity_id INTEGER NOT NULL,
            map_id INTEGER NOT NULL,
            area_id INTEGER NOT NULL,
            blueprint_type TEXT NOT NULL,
            in_sleep INTEGER NOT NULL,
            is_hidden INTEGER NOT NULL,
            cell_x INTEGER,
            cell_y INTEGER,
            spawnable INTEGER NOT NULL,
            exploratory_degree INTEGER NOT NULL,
            is_sun_spirit INTEGER NOT NULL,
            data TEXT NOT NULL
        );

        CREATE TABLE template_configs (
            id INTEGER PRIMARY KEY,
            idx INTEGER NOT NULL,
            blueprint_type TEXT NOT NULL,
            is_passenger INTEGER NOT NULL,
            data TEXT NOT NULL
        );

        CREATE TABLE buffs (
            id INTEGER PRIMARY KEY,
            id_prefix INTEGER NOT NULL,
            is_infinite INTEGER NOT NULL,
            data TEXT NOT NULL
        );

        CREATE TABLE entity_skill_preload (
            idx INTEGER PRIMARY KEY,
            id INTEGER NOT NULL,
            actor_blueprint TEXT NOT NULL,
            skill_id INTEGER NOT NULL,
            skill_prefix INTEGER NOT NULL,
            data TEXT NOT NULL
        );

        CREATE TABLE kv_int (
            tbl TEXT NOT NULL,
            key_id INTEGER NOT NULL,
            data TEXT NOT NULL,
            PRIMARY KEY (tbl, key_id)
        );

        CREATE TABLE kv_str (
            tbl TEXT NOT NULL,
            key_str TEXT NOT NULL,
            data TEXT NOT NULL,
            PRIMARY KEY (tbl, key_str)
        );

        CREATE TABLE node_trees (
            kind INTEGER NOT NULL,
            owner_id INTEGER NOT NULL,
            seq INTEGER NOT NULL,
            data TEXT NOT NULL,
            PRIMARY KEY (kind, owner_id, seq)
        );

        CREATE TABLE node_tree_twins (
            kind INTEGER NOT NULL,
            broken_owner_id INTEGER NOT NULL,
            pure_owner_id INTEGER NOT NULL,
            PRIMARY KEY (kind, broken_owner_id)
        );

        CREATE TABLE plot_handbook_steps (
            quest_id INTEGER NOT NULL,
            step_idx INTEGER NOT NULL,
            tid_tip TEXT NOT NULL,
            flow_list TEXT NOT NULL,
            flow_id INTEGER NOT NULL,
            state_id INTEGER NOT NULL,
            PRIMARY KEY (quest_id, step_idx)
        );

        CREATE TABLE entity_owners (
            map_id INTEGER NOT NULL,
            entity_id INTEGER NOT NULL,
            owner_type TEXT NOT NULL,
            owner_id INTEGER NOT NULL
        );

        CREATE TABLE child_entity_owners (
            map_id INTEGER NOT NULL,
            entity_id INTEGER NOT NULL,
            parent_map_id INTEGER NOT NULL,
            parent_entity_id INTEGER NOT NULL
        );

        CREATE TABLE raw_files (
            name TEXT PRIMARY KEY,
            data TEXT NOT NULL
        );
    """)

    # 1. BlueprintConfig helper map + TemplateConfig import
    bp_map = {}
    with open(os.path.join(bindata_dir, "BlueprintConfig.json"), "r", encoding="utf-8") as f:
        bp_rows = json.load(f)
    for row in bp_rows:
        bp_type = row.get("BlueprintType") or ""
        if bp_type and bp_type not in bp_map:
            bp_map[bp_type] = (row.get("EntityLogic") or "", row.get("EntityType") or "")
    del bp_rows

    tpl_reward_flags = {}
    with open(os.path.join(bindata_dir, "TemplateConfig.json"), "r", encoding="utf-8") as f:
        tpl_rows = json.load(f)
    tpl_batch = []
    for idx, row in enumerate(tpl_rows):
        bp_type = row.get("BlueprintType") or ""
        comps = row.get("ComponentsData") or {}
        has_rw = "RewardComponent" in comps and comps["RewardComponent"] is not None
        has_tb = "TreasureBoxComponent" in comps and comps["TreasureBoxComponent"] is not None
        if bp_type and bp_type not in tpl_reward_flags:
            tpl_reward_flags[bp_type] = (has_rw, has_tb)
        is_passenger = 1 if ("Passenger" in bp_type) else 0
        tpl_batch.append((int(row["Id"]), idx, bp_type, is_passenger, json.dumps(row, separators=(",", ":"), ensure_ascii=False)))
    conn.executemany("INSERT OR REPLACE INTO template_configs VALUES (?,?,?,?,?)", tpl_batch)
    conn.commit()
    del tpl_rows, tpl_batch

    # 2. LevelEntityConfig streaming insert (prefer LevelEntityConfig.json, fall back to _1..N)
    le_idx = 0

    def insert_level_entity_rows(rows_iter) -> None:
        nonlocal le_idx
        batch = []
        for row in rows_iter:
            bp_type = row.get("BlueprintType") or ""
            sp_flag = compute_spawnable(bp_type, bp_map, tpl_reward_flags)
            tr = row.get("Transform") or []
            cx = cy = None
            if sp_flag and len(tr) >= 1 and isinstance(tr[0], dict):
                px = float(tr[0].get("X", 0.0)) / 100.0
                py = float(tr[0].get("Y", 0.0)) / 100.0
                cx = cell_coord(px)
                cy = cell_coord(py)
                if cx is None or cy is None:
                    sp_flag = 0
            comps = row.get("ComponentsData") or {}
            bi = comps.get("BaseInfoComponent") or {}
            cat = bi.get("Category") or {}
            exp_deg = int(cat.get("ExploratoryDegree") or 0)
            is_sun = 1 if ("RiLing" in bp_type or "SunSpirit" in bp_type) else 0
            batch.append((
                le_idx,
                int(row.get("EntityId", 0)),
                int(row.get("MapId", 0)),
                int(row.get("AreaId", 0)),
                bp_type,
                1 if row.get("InSleep") else 0,
                1 if row.get("IsHidden") else 0,
                cx,
                cy,
                sp_flag,
                exp_deg,
                is_sun,
                json.dumps(row, separators=(",", ":"), ensure_ascii=False),
            ))
            le_idx += 1
            if len(batch) >= 20000:
                conn.executemany("INSERT INTO level_entities VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?)", batch)
                conn.commit()
                batch.clear()
        if batch:
            conn.executemany("INSERT INTO level_entities VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?)", batch)
            conn.commit()

    full_le_path = os.path.join(bindata_dir, "LevelEntityConfig.json")
    if os.path.exists(full_le_path):
        insert_level_entity_rows(iter_json_array_stream(full_le_path))
    else:
        chunk = 1
        while True:
            path = os.path.join(bindata_dir, f"LevelEntityConfig_{chunk}.json")
            if not os.path.exists(path):
                break
            with open(path, "r", encoding="utf-8") as f:
                rows = json.load(f)
            insert_level_entity_rows(rows)
            del rows
            chunk += 1
    del bp_map, tpl_reward_flags

    # 3. Buff.json
    with open(os.path.join(bindata_dir, "Buff.json"), "r", encoding="utf-8") as f:
        buff_rows = json.load(f)
    batch = []
    for row in buff_rows:
        bid = int(row["Id"])
        s = str(bid)
        pref = int(s[:4]) if len(s) > 4 else 0
        is_inf = 1 if (
            row.get("DurationPolicy") == 1
            and not row.get("ApplicationSourceTagRequirements")
            and not row.get("ApplicationTagRequirements")
            and not row.get("PrematureExpirationEffects")
        ) else 0
        batch.append((bid, pref, is_inf, json.dumps(row, separators=(",", ":"), ensure_ascii=False)))
    conn.executemany("INSERT OR REPLACE INTO buffs VALUES (?,?,?,?)", batch)
    conn.commit()
    del buff_rows, batch

    # 4. EntitySkillPreload.json
    with open(os.path.join(bindata_dir, "EntitySkillPreload.json"), "r", encoding="utf-8") as f:
        esp_rows = json.load(f)
    batch = []
    for idx, row in enumerate(esp_rows):
        sid = int(row.get("SkillId", 0))
        sstr = str(sid)
        spref = int(sstr[:4]) if len(sstr) >= 4 else sid
        batch.append((
            idx,
            int(row.get("Id", idx + 1)),
            row.get("ActorBlueprint") or "",
            sid,
            spref,
            json.dumps(row, separators=(",", ":"), ensure_ascii=False),
        ))
    conn.executemany("INSERT INTO entity_skill_preload VALUES (?,?,?,?,?,?)", batch)
    conn.commit()
    del esp_rows, batch

    # 5. KV Int & KV Str tables
    for tbl, kfield in KV_INT_TABLES:
        path = os.path.join(bindata_dir, f"{tbl}.json")
        if not os.path.exists(path):
            continue
        with open(path, "r", encoding="utf-8") as f:
            rows = json.load(f)
        if isinstance(rows, dict):
            rows = list(rows.values())
        batch = [(tbl, int(r[kfield]), json.dumps(r, separators=(",", ":"), ensure_ascii=False)) for r in rows]
        conn.executemany("INSERT OR REPLACE INTO kv_int VALUES (?,?,?)", batch)
        conn.commit()
        del rows, batch

    for tbl, kfield in KV_STR_TABLES:
        path = os.path.join(bindata_dir, f"{tbl}.json")
        if not os.path.exists(path):
            continue
        with open(path, "r", encoding="utf-8") as f:
            rows = json.load(f)
        if isinstance(rows, dict):
            rows = list(rows.values())
        batch = [(tbl, str(r[kfield]), json.dumps(r, separators=(",", ":"), ensure_ascii=False)) for r in rows]
        conn.executemany("INSERT OR REPLACE INTO kv_str VALUES (?,?,?)", batch)
        conn.commit()
        del rows, batch

    # 6. Node Trees (QuestNodeData=0, LevelPlayNodeData=1) + content-verified Pure-DFS Twins
    for kind, fname in ((0, "QuestNodeData.json"), (1, "LevelPlayNodeData.json")):
        path = os.path.join(bindata_dir, fname)
        if not os.path.exists(path):
            continue
        with open(path, "r", encoding="utf-8") as f:
            rows = json.load(f)
        seq_counter = {}
        batch = []
        for entry in rows:
            k = str(entry.get("Key", ""))
            us = k.find("_")
            if us <= 0:
                continue
            try:
                owner_id = int(k[:us])
            except ValueError:
                continue
            seq = seq_counter.get(owner_id, 0)
            seq_counter[owner_id] = seq + 1
            data = entry.get("Data")
            if data is None:
                continue
            batch.append((kind, owner_id, seq, json.dumps(data, separators=(",", ":"), ensure_ascii=False)))
            if len(batch) >= 20000:
                conn.executemany("INSERT INTO node_trees VALUES (?,?,?,?)", batch)
                batch.clear()
        if batch:
            conn.executemany("INSERT INTO node_trees VALUES (?,?,?,?)", batch)
        conn.commit()
        del batch, seq_counter

        twin_batch = _compute_twin_mappings(kind, rows, bindata_dir)
        if twin_batch:
            conn.executemany("INSERT OR REPLACE INTO node_tree_twins VALUES (?,?,?)", twin_batch)
            conn.commit()
        del rows, twin_batch

    # 6b. PlotHandBookConfig chronological quest steps
    phb_path = os.path.join(bindata_dir, "PlotHandBookConfig.json")
    if os.path.exists(phb_path):
        with open(phb_path, "r", encoding="utf-8") as f:
            phb_rows = json.load(f)
        phb_batch = []
        for entry in phb_rows:
            qid_val = entry.get("QuestId")
            if qid_val is None:
                continue
            qid = int(qid_val)
            for step_idx, item in enumerate(entry.get("Data") or []):
                if not isinstance(item, dict):
                    continue
                tid_tip = str(item.get("TidTip") or "")
                fl = item.get("Flow") or {}
                if not isinstance(fl, dict):
                    fl = {}
                flow_list = str(fl.get("FlowListName") or "")
                flow_id = int(fl.get("FlowId") or 0)
                state_id = int(fl.get("StateId") or 0)
                phb_batch.append((qid, step_idx, tid_tip, flow_list, flow_id, state_id))
        if phb_batch:
            conn.executemany(
                "INSERT OR REPLACE INTO plot_handbook_steps VALUES (?,?,?,?,?,?)",
                phb_batch,
            )
            conn.commit()
        del phb_rows, phb_batch

    # 7. EntityOwnerData & ChildEntityOwnerData indexed lookup tables
    eo_path = os.path.join(bindata_dir, "EntityOwnerData.json")
    if os.path.exists(eo_path):
        with open(eo_path, "r", encoding="utf-8") as f:
            eo_rows = json.load(f)
        eo_batch = []
        for entry in eo_rows:
            guid = str(entry.get("Guid") or "")
            if "_" not in guid:
                continue
            ms, es = guid.split("_", 1)
            try:
                mid = int(ms)
                eid = int(es)
            except ValueError:
                continue
            for o in entry.get("Owner") or []:
                otype = str(o.get("Type") or "")
                oid = int(o.get("QuestId") or o.get("LevelPlayId") or 0)
                if otype in ("Quest", "LevelPlay") and oid > 0:
                    eo_batch.append((mid, eid, otype, oid))
                    if len(eo_batch) >= 20000:
                        conn.executemany("INSERT INTO entity_owners VALUES (?,?,?,?)", eo_batch)
                        eo_batch.clear()
        if eo_batch:
            conn.executemany("INSERT INTO entity_owners VALUES (?,?,?,?)", eo_batch)
        conn.commit()
        del eo_rows, eo_batch

    ceo_path = os.path.join(bindata_dir, "ChildEntityOwnerData.json")
    if os.path.exists(ceo_path):
        with open(ceo_path, "r", encoding="utf-8") as f:
            ceo_rows = json.load(f)
        ceo_batch = []
        for entry in ceo_rows:
            guid = str(entry.get("Guid") or "")
            if "_" not in guid:
                continue
            ms, es = guid.split("_", 1)
            try:
                mid = int(ms)
                eid = int(es)
            except ValueError:
                continue
            for o in entry.get("Owner") or []:
                if o.get("Type") == "Entity" and o.get("EntityId"):
                    ceo_batch.append((mid, eid, int(o.get("LevelId") or 0), int(o["EntityId"])))
                    if len(ceo_batch) >= 20000:
                        conn.executemany("INSERT INTO child_entity_owners VALUES (?,?,?,?)", ceo_batch)
                        ceo_batch.clear()
        if ceo_batch:
            conn.executemany("INSERT INTO child_entity_owners VALUES (?,?,?,?)", ceo_batch)
        conn.commit()
        del ceo_rows, ceo_batch

    # 8. Remaining JSON files stored in raw_files for fast RewardIndex & DataTables loading
    stamps = collect_bindata_stamps(bindata_dir)
    raw_batch = []
    for name in sorted(stamps):
        fname = name + ".json"
        if fname.startswith(DEDICATED_HANDLED_PREFIXES):
            continue
        path = os.path.join(bindata_dir, fname)
        with open(path, "r", encoding="utf-8") as f:
            raw = f.read()
        raw_batch.append((name, raw))
        if len(raw_batch) >= 50:
            conn.executemany("INSERT OR REPLACE INTO raw_files VALUES (?,?)", raw_batch)
            conn.commit()
            raw_batch.clear()
    if raw_batch:
        conn.executemany("INSERT OR REPLACE INTO raw_files VALUES (?,?)", raw_batch)
        conn.commit()

    # 8. Build Indexes & Stamps
    conn.executescript("""
        CREATE INDEX idx_le_map_eid ON level_entities(map_id, entity_id);
        CREATE INDEX idx_le_eid ON level_entities(entity_id);
        CREATE INDEX idx_le_cell ON level_entities(map_id, spawnable, cell_x, cell_y);
        CREATE INDEX idx_le_map_sp ON level_entities(map_id, spawnable);
        CREATE INDEX idx_le_bp ON level_entities(map_id, blueprint_type);
        CREATE INDEX idx_le_area_exp ON level_entities(area_id, exploratory_degree);
        CREATE INDEX idx_le_sun ON level_entities(is_sun_spirit) WHERE is_sun_spirit = 1;

        CREATE INDEX idx_tpl_bp ON template_configs(blueprint_type);
        CREATE INDEX idx_tpl_pass ON template_configs(is_passenger) WHERE is_passenger = 1;

        CREATE INDEX idx_buff_auto ON buffs(id_prefix, is_infinite);

        CREATE INDEX idx_esp_bp ON entity_skill_preload(actor_blueprint);
        CREATE INDEX idx_esp_pref ON entity_skill_preload(skill_prefix);
        CREATE INDEX idx_entity_owners ON entity_owners(map_id, entity_id);
        CREATE INDEX idx_child_entity_owners ON child_entity_owners(map_id, entity_id);
    """)

    conn.executemany(
        "INSERT INTO _file_stamps VALUES (?,?,?)",
        [(k, v[0], v[1]) for k, v in stamps.items()],
    )
    conn.execute("INSERT INTO _meta VALUES ('schema_version', ?)", (SCHEMA_VERSION,))
    conn.execute("INSERT INTO _meta VALUES ('built_at', ?)", (str(int(time.time())),))
    conn.commit()
    conn.close()

    os.replace(tmp_path, out_path)
    elapsed = time.time() - t0
    sz_mb = os.path.getsize(out_path) / (1024 * 1024)
    print(f"[build_assets_db] Built {out_path} ({sz_mb:.1f} MiB) in {elapsed:.2f}s ({le_idx} level_entities)")


def main() -> int:
    import argparse
    ap = argparse.ArgumentParser()
    ap.add_argument("--bindata", default="assets/BinData")
    ap.add_argument("--out", default="assets/assets.db")
    ap.add_argument("--if-stale", action="store_true")
    ap.add_argument("--write-version", default=None)
    args = ap.parse_args()
    if args.if_stale and is_db_fresh(args.out, args.bindata):
        print(f"[build_assets_db] {args.out} is up to date.")
        return 0
    build_db(args.bindata, args.out)
    if args.write_version:
        write_version_manifest(args.out, args.write_version)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
