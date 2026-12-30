"""Compile workspace snapshots and replace compatible function code in loaded modules."""

import ast
import json
import os
import sys
import types


def normalized(path):
    if not isinstance(path, str) or not path:
        return None
    return os.path.normcase(os.path.realpath(path))


def code_objects(block):
    codes = {}
    for value in block.co_consts:
        if isinstance(value, types.CodeType):
            if value.co_name in codes:
                codes[value.co_name] = None
            else:
                codes[value.co_name] = value
    return codes


def signature(code):
    positional = code.co_argcount + code.co_kwonlyargcount
    positional += bool(code.co_flags & 0x04) + bool(code.co_flags & 0x08)
    return (
        code.co_posonlyargcount,
        code.co_argcount,
        code.co_kwonlyargcount,
        code.co_flags & (0x04 | 0x08 | 0x20 | 0x80 | 0x200),
        code.co_varnames[:positional],
        code.co_freevars,
    )


def collect(tree, compiled, namespace, path, plan, counts, prefix=""):
    codes = code_objects(compiled)
    for node in tree.body:
        if not isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef, ast.ClassDef)):
            continue
        old = namespace.get(node.name)
        new_code = codes.get(node.name)
        qualified_name = prefix + node.name
        wrapper = type(old)
        if wrapper in (classmethod, staticmethod):
            old = old.__func__
        if isinstance(node, ast.ClassDef):
            if (
                isinstance(old, type)
                and old.__qualname__ == qualified_name
                and new_code is not None
                and not node.decorator_list
            ):
                collect(node, new_code, vars(old), path, plan, counts, qualified_name + ".")
            else:
                counts["skipped"] += 1
            continue
        decorators = node.decorator_list
        allowed = not decorators and wrapper is types.FunctionType or (
            len(decorators) == 1
            and isinstance(decorators[0], ast.Name)
            and wrapper in (classmethod, staticmethod)
            and decorators[0].id == wrapper.__name__
        )
        if (
            not allowed
            or not isinstance(old, types.FunctionType)
            or new_code is None
            or old.__qualname__ != qualified_name
            or normalized(old.__code__.co_filename) != path
            or signature(old.__code__) != signature(new_code)
        ):
            counts["skipped"] += 1
            continue
        if old.__code__ != new_code:
            plan[id(old)] = (old, old.__code__, new_code)


def reload_sources(sources):
    modules = {}
    for module in list(sys.modules.values()):
        if not isinstance(module, types.ModuleType):
            continue
        path = normalized(vars(module).get("__file__"))
        if path is not None and path.endswith(".py"):
            modules.setdefault(path, []).append(module)

    plan = {}
    counts = {"loaded": 0, "missing": 0, "skipped": 0}
    for item in sources:
        path = normalized(item["path"])
        tree = ast.parse(item["source"], filename=item["path"])
        compiled = compile(tree, item["path"], "exec", dont_inherit=True)
        if path not in modules:
            counts["missing"] += 1
            continue
        counts["loaded"] += 1
        for module in modules[path]:
            collect(tree, compiled, vars(module), path, plan, counts)

    applied = []
    try:
        for function, previous, updated in plan.values():
            function.__code__ = updated
            applied.append((function, previous))
    except BaseException:
        for function, previous in reversed(applied):
            function.__code__ = previous
        raise

    return [len(applied), counts["loaded"], counts["missing"], counts["skipped"]]


result = reload_sources(json.loads(payload))
