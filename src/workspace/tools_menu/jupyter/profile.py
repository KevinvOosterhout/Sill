import io
import json
import marshal
import math
import pstats
import sys

INPUT_LIMIT = 4 * 1024 * 1024
ROW_LIMIT = 10_000


def limit_resources():
    try:
        import resource

        resource.setrlimit(resource.RLIMIT_CPU, (4, 4))
        resource.setrlimit(resource.RLIMIT_AS, (256 * 1024 * 1024,) * 2)
    except (ImportError, OSError, ValueError):
        pass


def profile_report(data):
    stream = io.BytesIO(data)
    if sys.version_info >= (3, 13):
        raw = marshal.load(stream, allow_code=False)
    else:
        raw = marshal.load(stream)
    if stream.read(1) or type(raw) is not dict:
        raise ValueError()
    for function, record in raw.items():
        if type(function) is not tuple or len(function) != 3:
            raise ValueError()
        file, line, name = function
        if type(file) is not str or type(line) is not int or type(name) is not str:
            raise ValueError()
        if type(record) is not tuple or len(record) != 5:
            raise ValueError()
        primitive, total, own, cumulative, callers = record
        if any(type(value) is not int or value < 0 for value in (primitive, total)):
            raise ValueError()
        if any(
            type(value) not in (int, float) or not math.isfinite(value) or value < 0
            for value in (own, cumulative)
        ):
            raise ValueError()
        if type(callers) is not dict:
            raise ValueError()

    profile = pstats.Stats(stream=io.StringIO())
    profile.stats = raw
    profile.get_top_level_stats()
    profile.sort_stats(pstats.SortKey.CUMULATIVE)
    rows = []
    for key in (profile.fcn_list or [])[:ROW_LIMIT]:
        file, line, function = key
        primitive, calls, own, cumulative, _ = raw[key]
        rows.append(
            {
                "file": file[:1024],
                "line": min(max(0, line), 4294967295),
                "function": function[:256],
                "primitive": primitive,
                "calls": calls,
                "own": own,
                "cumulative": cumulative,
            }
        )
    return {
        "calls": profile.total_calls,
        "primitive": profile.prim_calls,
        "total": profile.total_tt,
        "rows": rows,
        "truncated": len(raw) > ROW_LIMIT,
    }


limit_resources()
try:
    snapshot = sys.stdin.buffer.read(INPUT_LIMIT + 1)
    if not snapshot or len(snapshot) > INPUT_LIMIT:
        raise ValueError()
    report = profile_report(snapshot)
    # Ensure no malformed or partially serialized response escapes.
    result = json.dumps(report, allow_nan=False, separators=(",", ":"))
except (EOFError, KeyError, MemoryError, OverflowError, TypeError, ValueError):
    result = '{"error":true}'
sys.stdout.write(result)
