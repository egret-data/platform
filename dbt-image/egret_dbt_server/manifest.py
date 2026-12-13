"""Lineage and autocomplete index from `target/manifest.json`, plus a small node selector."""
import json
import os
import re

from .errors import ApiError

MAX_MANIFEST = 200 * 1024 * 1024
NODE_TYPES = {"model", "seed", "snapshot", "analysis"}
LINEAGE_TYPES = {"model", "seed", "snapshot", "source", "exposure", "metric", "test", "analysis"}


def load(project_dir):
    path = os.path.join(project_dir, "target", "manifest.json")
    try:
        st = os.stat(path)
    except OSError:
        raise ApiError(
            404, "manifest_not_found",
            "no manifest yet: run `dbt parse` (or any dbt command) in this session first",
        )
    if st.st_size > MAX_MANIFEST:
        raise ApiError(500, "internal", "manifest too large")
    with open(path) as f:
        return json.load(f), st.st_mtime


def stale(project_dir, mtime):
    """The manifest is older than a file that defines the project."""
    for root, dirs, files in os.walk(project_dir):
        dirs[:] = [d for d in dirs if d not in ("target", "dbt_packages", "logs", ".git")
                   and not d.startswith(".")]
        for n in files:
            if n.endswith((".sql", ".yml", ".yaml", ".csv", ".md")):
                try:
                    if os.stat(os.path.join(root, n)).st_mtime > mtime + 1:
                        return True
                except OSError:
                    pass
    return False


def _entities(m):
    nodes = {}
    for uid, n in (m.get("nodes") or {}).items():
        nodes[uid] = n
    for uid, n in (m.get("sources") or {}).items():
        nodes[uid] = n
    for uid, n in (m.get("exposures") or {}).items():
        nodes[uid] = n
    for uid, n in (m.get("metrics") or {}).items():
        nodes[uid] = n
    return nodes


def _edges(m, ents):
    """(upstream, downstream) pairs from parent_map (fallback: depends_on.nodes)."""
    out = []
    pm = m.get("parent_map")
    if pm is None:
        pm = {u: ((n.get("depends_on") or {}).get("nodes") or []) for u, n in ents.items()}
    for child, parents in pm.items():
        if child not in ents:
            continue
        for p in parents:
            if p in ents:
                out.append((p, child))
    return out


_GRAPH = re.compile(r"^(@)?(?:(\d*)\+)?([^+]+?)(?:\+(\d*))?$")


def _match(ents, method, value):
    out = set()
    for uid, n in ents.items():
        rt = n.get("resource_type")
        if method == "name":
            ok = n.get("name") == value or uid == value
        elif method == "tag":
            ok = value in (n.get("tags") or [])
        elif method == "path":
            p = (n.get("original_file_path") or "").replace("\\", "/")
            v = value.rstrip("/")
            ok = p == v or p.startswith(v + "/")
        elif method in ("resource_type", "type"):
            ok = rt == value
        elif method == "fqn":
            fqn = ".".join(n.get("fqn") or [])
            ok = fqn == value or fqn.startswith(value + ".")
        elif method == "source":
            ok = rt == "source" and (n.get("source_name") == value
                                     or f"{n.get('source_name')}.{n.get('name')}" == value)
        else:
            raise ApiError(400, "invalid_input", f"unsupported selector method {method}")
        if ok:
            out.add(uid)
    return out


def _walk(start, adj, depth):
    seen, frontier, d = set(start), set(start), 0
    while frontier and (depth is None or d < depth):
        nxt = set()
        for u in frontier:
            for v in adj.get(u, ()):
                if v not in seen:
                    seen.add(v)
                    nxt.add(v)
        frontier = nxt
        d += 1
    return seen


MAX_SELECT = 1000   # characters of a selection expression
MAX_DEPTH_DIGITS = 4  # `N+`/`+N`: a longer number is refused (int() of a huge digit string raises)


def select(ents, edges, expr):
    """dbt selection subset: `[N+]name[+N]`, `method:value`, space = union, comma = intersection."""
    if len(expr) > MAX_SELECT:
        raise ApiError(400, "invalid_input", f"selector is longer than {MAX_SELECT} characters")
    up, down = {}, {}
    for a, b in edges:
        down.setdefault(a, []).append(b)
        up.setdefault(b, []).append(a)
    union = set()
    for token in expr.split():
        inter = None
        for part in token.split(","):
            g = _GRAPH.fullmatch(part)
            if not g:
                raise ApiError(400, "invalid_input", "invalid selector")
            at, nup, body, ndown = g.groups()
            if len(nup or "") > MAX_DEPTH_DIGITS or len(ndown or "") > MAX_DEPTH_DIGITS:
                raise ApiError(400, "invalid_input", "invalid selector depth")
            method, _, value = body.partition(":") if ":" in body else ("name", "", body)
            base = _match(ents, method, value)
            parents = bool(re.match(r"^@?\d*\+", part))
            children = bool(re.search(r"\+\d*$", part))
            got = set(base)
            if parents:
                got |= _walk(base, up, int(nup) if nup else None)
            if children:
                got |= _walk(base, down, int(ndown) if ndown else None)
            if at:
                got |= _walk(_walk(base, down, None), up, None)
            inter = got if inter is None else inter & got
        union |= inter or set()
    return union


def lineage(project_dir, expr):
    m, mtime = load(project_dir)
    ents = _entities(m)
    edges = _edges(m, ents)
    keep = set(select(ents, edges, expr)) if expr else {
        u for u, n in ents.items() if n.get("resource_type") in LINEAGE_TYPES
    }
    keep = {u for u in keep if ents[u].get("resource_type") in LINEAGE_TYPES}
    nodes = []
    for uid in sorted(keep):
        n = ents[uid]
        nodes.append({
            "unique_id": uid,
            "name": n.get("name") or uid,
            "resource_type": n.get("resource_type") or "unknown",
            "path": n.get("path"),
            "original_file_path": n.get("original_file_path"),
            "materialized": (n.get("config") or {}).get("materialized"),
        })
    return {
        "nodes": nodes,
        "edges": [{"from": a, "to": b} for a, b in sorted(edges) if a in keep and b in keep],
        "stale": stale(project_dir, mtime),
    }


def index(project_dir):
    m, _ = load(project_dir)
    nodes = []
    for uid, n in sorted(_entities(m).items()):
        rt = n.get("resource_type")
        if rt not in NODE_TYPES and rt != "source":
            continue
        cols = [{"name": c.get("name"), "data_type": c.get("data_type"),
                 "description": c.get("description") or None}
                for c in (n.get("columns") or {}).values() if c.get("name")]
        nodes.append({
            "unique_id": uid, "name": n.get("name") or uid, "resource_type": rt,
            "path": n.get("original_file_path"), "schema": n.get("schema"), "columns": cols,
        })
    macros = []
    for uid, mac in sorted((m.get("macros") or {}).items()):
        macros.append({
            "name": mac.get("name") or uid, "package": mac.get("package_name") or "",
            "path": mac.get("original_file_path"),
            "arguments": [a.get("name") for a in (mac.get("arguments") or []) if a.get("name")],
        })
    return {"nodes": nodes, "macros": macros}


_REF = re.compile(r"""ref\(\s*(?:['"][\w.\-]+['"]\s*,\s*)?['"]([\w.\-]+)['"]""")
_BUILT_TYPES = {"model", "seed", "snapshot"}


def upstream_models(project_dir, path=None, sql=None, relation=None, schema=None):
    """Names of the models, seeds and snapshots a file (or inline SQL) reads, directly or not.

    `relation` (`catalog.schema.table`) or `schema`, when the engine named what is missing,
    narrow the answer to the nodes that live there; if nothing matches (the missing table is the
    previewed model itself, or not a model at all) the answer is empty, never every ancestor. Ephemeral models are never built, so they are left out. An empty list means the
    manifest is missing or the file is not in it."""
    try:
        m, _ = load(project_dir)
    except ApiError:
        return []
    nodes = m.get("nodes") or {}
    parents = m.get("parent_map") or {
        u: ((n.get("depends_on") or {}).get("nodes") or []) for u, n in nodes.items()}
    if path is not None:
        p = path.lstrip("./")
        first = [par for u, n in nodes.items()
                 if n.get("resource_type") in NODE_TYPES
                 and (n.get("original_file_path") or "").endswith(p)
                 for par in parents.get(u, [])]
    else:
        names = set(_REF.findall(sql or ""))
        first = [u for u, n in nodes.items()
                 if n.get("resource_type") in _BUILT_TYPES and n.get("name") in names]
    seen, todo, found = set(), list(first), []
    while todo:
        u = todo.pop()
        n = nodes.get(u)
        if n is None or u in seen:
            continue
        seen.add(u)
        todo.extend(parents.get(u, []))
        if n.get("resource_type") in _BUILT_TYPES and \
                (n.get("config") or {}).get("materialized") != "ephemeral":
            found.append(n)
    if relation or schema:
        parts = (relation or "").split(".")
        keep = [n for n in found
                if (relation and (n.get("alias") or n.get("name")) == parts[-1]
                    and (len(parts) < 2 or n.get("schema") == parts[-2]))
                or (not relation and n.get("schema") == schema)]
        found = keep
    return sorted({n["name"] for n in found if n.get("name")})
