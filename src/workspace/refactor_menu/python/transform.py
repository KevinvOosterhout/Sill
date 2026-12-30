"""Plan changes to an editor snapshot with Python's parser. Never import project source."""

import ast
import builtins
import io
import json
import keyword
import pathlib
import re
import symtable
import sys
import tokenize
import unicodedata
import uuid


class Unsupported(Exception):
    pass


def fail(message):
    raise Unsupported(message)


class Snapshot:
    def __init__(self, value):
        self.text = value["source"]
        self.data = self.text.encode("utf-8")
        self.start, self.end = value["start"], value["end"]
        self.name = value["name"]
        self.path = pathlib.Path(value["path"])
        self.root = pathlib.Path(value["root"])
        self.details = value["details"]
        self.lines = self.data.splitlines(keepends=True)
        self.starts = [0]
        for line in self.lines:
            self.starts.append(self.starts[-1] + len(line))
        self.tree = None

    def parse(self):
        self.tree = ast.parse(self.text, filename=self.path.name)
        self.parents = {}
        for node in ast.walk(self.tree):
            self.parents.update((child, node) for child in ast.iter_child_nodes(node))
        return self.tree

    def at(self, line, byte=0):
        return self.starts[line - 1] + byte

    def span(self, node):
        return self.at(node.lineno, node.col_offset), self.at(node.end_lineno, node.end_col_offset)

    def targets(self, node):
        return ast.walk(node)

    def selection(self):
        raw = self.data[self.start:self.end]
        return self.start + len(raw) - len(raw.lstrip()), self.start + len(raw.rstrip())

    def ancestors(self, node):
        while node in self.parents:
            node = self.parents[node]
            yield node

    def indent(self, node):
        indent = self.lines[node.lineno - 1][:node.col_offset]
        if indent.strip():
            fail("Choose a statement or definition on its own line.")
        return indent.decode("utf-8")

    def rewrite(self, edits):
        data = self.data
        for start, end, text in sorted(edits, reverse=True):
            data = data[:start] + text.encode("utf-8") + data[end:]
        return data.decode("utf-8")

    def identifier(self):
        name = unicodedata.normalize("NFKC", self.name)
        if not name.isidentifier() or keyword.iskeyword(name):
            fail("Enter a valid Python identifier.")
        return name

    def validated(self, code):
        compile(code, self.path.name, "exec", dont_inherit=True)
        return code


def is_docstring(node):
    return isinstance(node, ast.Expr) and isinstance(node.value, ast.Constant) and isinstance(node.value.value, str)


def receiver_of(function):
    positional = function.args.posonlyargs + function.args.args
    if not positional or function.decorator_list:
        fail("Choose a regular instance method with an explicit receiver.")
    name = positional[0].arg
    if any(isinstance(node, ast.Name) and node.id == name and not isinstance(node.ctx, ast.Load)
           for node in ast.walk(function)):
        fail("Choose a method that keeps its instance receiver unchanged.")
    return name


def introduce_attribute(source):
    tree = source.parse()
    name = source.identifier()
    lo, hi = source.selection()

    def literal(node):
        if isinstance(node, ast.Constant):
            return node.value is None or type(node.value) in (str, bytes, int, float, complex, bool)
        return isinstance(node, ast.UnaryOp) and isinstance(node.op, (ast.UAdd, ast.USub, ast.Invert)) and literal(node.operand)

    node = next((node for node in ast.walk(tree) if literal(node) and source.span(node) == (lo, hi)), None)
    if node is None:
        fail("Select a complete immutable literal in an instance method.")
    scopes = [item for item in source.ancestors(node) if isinstance(item, (
        ast.FunctionDef, ast.AsyncFunctionDef, ast.ClassDef, ast.Lambda,
        ast.ListComp, ast.SetComp, ast.DictComp, ast.GeneratorExp,
    ))]
    if len(scopes) < 2 or not isinstance(scopes[0], (ast.FunctionDef, ast.AsyncFunctionDef)) or not isinstance(scopes[1], ast.ClassDef):
        fail("Select a literal directly inside an instance method.")
    method, owner = scopes[:2]
    if source.parents[method] is not owner or lo < source.span(method.body[0])[0]:
        fail("Select a literal in the method body, after the method signature.")
    if is_docstring(method.body[0]) and source.span(method.body[0])[1] >= hi:
        fail("Choose a value other than the method docstring.")
    if owner.bases or owner.keywords or owner.decorator_list:
        fail("Introduce Attribute supports classes without inheritance, decorators, or a metaclass.")
    if any(isinstance(item, getattr(ast, "pattern", ())) for item in source.ancestors(node)):
        fail("Choose a literal outside pattern matching.")
    receiver = receiver_of(method)
    restricted = {name, "__slots__", "__setattr__", "__getattribute__", "__new__", "__delattr__"}
    for item in ast.walk(owner):
        if (isinstance(item, ast.Attribute) and item.attr == name
            or isinstance(item, ast.Name) and isinstance(item.ctx, ast.Store) and item.id in restricted
            or isinstance(item, (ast.FunctionDef, ast.AsyncFunctionDef, ast.ClassDef)) and item.name in restricted):
            fail("Choose an unused attribute name on a class with standard instance attributes.")

    constructor = next((item for item in owner.body
                        if isinstance(item, (ast.FunctionDef, ast.AsyncFunctionDef)) and item.name == "__init__"), None)
    value = source.data[lo:hi].decode("utf-8")
    if "\n" in value or "\r" in value:
        fail("Select a single-line literal for the new attribute.")
    edits = [(lo, hi, f"{receiver}.{name}")]
    if constructor is None:
        first_member = owner.body[1] if is_docstring(owner.body[0]) and len(owner.body) > 1 else owner.body[0]
        decorator = first_member.decorator_list[0] if isinstance(first_member, (ast.FunctionDef, ast.AsyncFunctionDef, ast.ClassDef)) and first_member.decorator_list else None
        first_line = decorator.lineno if decorator is not None else first_member.lineno
        indent = source.indent(first_member)
        offset = source.at(first_line)
        edits.append((offset, offset, f"{indent}def __init__(self):\n{indent}    self.{name} = {value}\n\n"))
    else:
        if isinstance(constructor, ast.AsyncFunctionDef):
            fail("Use a synchronous constructor.")
        constructor_receiver = receiver_of(constructor)
        first = constructor.body[0]
        if is_docstring(first):
            if len(constructor.body) == 1:
                if first.lineno == constructor.lineno:
                    fail("Put the constructor body on separate lines first.")
                offset = source.at(first.end_lineno + 1)
                separator = "" if source.lines[first.end_lineno - 1].endswith((b"\n", b"\r")) else "\n"
                edits.append((offset, offset, f"{separator}{source.indent(first)}{constructor_receiver}.{name} = {value}\n"))
                return source.validated(source.rewrite(edits))
            first = constructor.body[1]
        indent = source.indent(first)
        offset = source.at(first.lineno)
        edits.append((offset, offset, f"{indent}{constructor_receiver}.{name} = {value}\n"))
    return source.validated(source.rewrite(edits))


FUNCTION = (ast.FunctionDef, ast.AsyncFunctionDef)
SCOPES = (*FUNCTION, ast.ClassDef, ast.Lambda, ast.ListComp, ast.SetComp, ast.DictComp, ast.GeneratorExp)
UNSUPPORTED = (
    *SCOPES, ast.NamedExpr, ast.Await, ast.Yield, ast.YieldFrom,
    ast.Global, ast.Nonlocal, ast.Return, ast.Break, ast.Continue, ast.Delete,
)
PURE_STATEMENTS = (ast.Assign, ast.AugAssign, ast.Expr, ast.Assert, ast.Pass)


def extraction_context(source, node):
    ancestors = list(source.ancestors(node))
    owner = next((entry for entry in ancestors if isinstance(entry, SCOPES)), None)
    top = ancestors[-2] if len(ancestors) >= 2 else node
    if owner is None:
        return None, None, top
    if not isinstance(owner, ast.FunctionDef) or source.span(node)[0] < source.span(owner.body[0])[0]:
        fail("Select code in a synchronous function body or module.")
    container = source.parents[owner]
    if container is not source.tree and not (isinstance(container, ast.ClassDef) and source.parents[container] is source.tree):
        fail("Choose module code, a top-level function, or a direct method on a top-level class.")
    scope = symtable.symtable(source.text, source.path.name, "exec")
    if isinstance(container, ast.ClassDef):
        scope = next(child for child in scope.get_children() if child.get_name() == container.name and child.get_lineno() == container.lineno)
    scope = next(child for child in scope.get_children() if child.get_name() == owner.name and child.get_lineno() == owner.lineno)
    return owner, scope, top


def binds(statement):
    nodes = []
    if isinstance(statement, ast.Assign):
        nodes = statement.targets
    elif isinstance(statement, (ast.AnnAssign, ast.AugAssign)):
        nodes = [statement.target]
    return [child.id for node in nodes for child in ast.walk(node) if isinstance(child, ast.Name) and isinstance(child.ctx, ast.Store)]


def loads(node):
    return [child.id for child in ast.walk(node) if isinstance(child, ast.Name) and isinstance(child.ctx, ast.Load)]


def inputs_outputs(source, nodes, owner, scope, selection_start, top):
    forbidden = {"locals", "vars", "eval", "exec", "super", "__class__", "__file__", "__package__"}
    if any(isinstance(item, UNSUPPORTED) or isinstance(item, ast.Name) and item.id in forbidden
           for node in nodes for item in ast.walk(node)):
        fail("The selection uses control flow, a nested scope, or frame-sensitive code that cannot move safely.")
    captures = []
    written = []
    all_writes = {name for node in nodes for name in binds(node)}
    always_bound = set()
    body = source.tree.body if owner is None else owner.body
    owner_boundary = top
    if owner is not None:
        owner_boundary = next(statement for statement in body if source.span(statement)[0] <= selection_start <= source.span(statement)[1])
    earlier = [statement for statement in body if source.span(statement)[1] <= source.span(owner_boundary)[0]]
    if owner is not None:
        args = owner.args
        always_bound.update(arg.arg for arg in args.posonlyargs + args.args + args.kwonlyargs)
        always_bound.update(arg.arg for arg in (args.vararg, args.kwarg) if arg is not None)
    for statement in earlier:
        for node in ast.walk(statement):
            if isinstance(node, ast.Name) and isinstance(node.ctx, ast.Del):
                always_bound.discard(node.id)
        # A normal assignment whose evaluation reaches the fragment has initialized all its targets.
        if isinstance(statement, ast.Assign) or isinstance(statement, ast.AnnAssign) and statement.value is not None:
            always_bound.update(binds(statement))
        if isinstance(statement, (ast.Import, ast.ImportFrom)):
            always_bound.update(alias.asname or alias.name.split(".", 1)[0] for alias in statement.names)
    for node in nodes:
        loads_here = loads(node)
        if isinstance(node, ast.AugAssign) and isinstance(node.target, ast.Name):
            loads_here.insert(0, node.target.id)
        for name in loads_here:
            if name in written or name in captures:
                continue
            if scope is None:
                should_capture = name in all_writes
            else:
                symbol = scope.lookup(name)
                should_capture = symbol.is_local() or symbol.is_free()
            if should_capture:
                if name not in always_bound:
                    fail(f"The input {name} must be initialized unconditionally before the selection.")
                captures.append(name)
        for name in binds(node):
            if scope is not None and (scope.lookup(name).is_declared_global() or scope.lookup(name).is_nonlocal()):
                fail(f"The selection assigns to {name} in an outer scope.")
            if name not in written:
                written.append(name)
    if owner is not None and any(
        isinstance(node, ast.Nonlocal) and any(name in captures for name in node.names)
        for node in ast.walk(owner)
    ):
        fail("The selection reads a local reassigned by a nested function.")
    return captures, written


def statement_group(source, start, end):
    for container in ast.walk(source.tree):
        for _, statements in ast.iter_fields(container):
            if not isinstance(statements, list):
                continue
            for index, first in enumerate(statements):
                if not isinstance(first, ast.stmt) or source.span(first)[0] != start:
                    continue
                group = []
                for item in statements[index:]:
                    if not isinstance(item, ast.stmt) or source.span(item)[1] > end:
                        break
                    group.append(item)
                    if source.span(item)[1] == end:
                        return group
    return []


def body_with_indent(source, span, first):
    lo, hi = span
    indent = source.indent(first).encode("utf-8")
    raw = indent + source.data[lo:hi]
    # Changing leading whitespace inside a physical string token changes its value.
    try:
        for token in tokenize.tokenize(io.BytesIO(raw).readline):
            if token.type == tokenize.STRING and token.start[0] != token.end[0]:
                fail("Select statements without multiline strings.")
    except tokenize.TokenError:
        fail("Select complete statements without unfinished continuations.")
    transformed = []
    for line in raw.splitlines(keepends=True):
        if line.startswith(indent) and line.strip():
            transformed.append(b"    " + line[len(indent):])
        elif not line.strip():
            transformed.append(line)
        else:
            fail("Select statements with consistent indentation.")
    return b"".join(transformed).decode("utf-8")


def extract_function(source):
    source.parse()
    name = source.identifier()
    existing = (ast.alias, ast.Name, *FUNCTION, ast.ClassDef, ast.arg)
    if name in dir(builtins) or any(
        isinstance(node, existing) and name in (getattr(node, "id", None), getattr(node, "name", None),
                                               getattr(node, "asname", None), getattr(node, "arg", None))
        for node in ast.walk(source.tree)
    ):
        fail("Choose an unused function name.")
    lo, hi = source.selection()
    if lo >= hi:
        fail("Select an expression or complete statements.")
    nodes = statement_group(source, lo, hi)
    statement = bool(nodes)
    if nodes:
        if any(not isinstance(node, PURE_STATEMENTS) for node in nodes):
            fail("Select complete straight-line statements or a single expression.")
        if is_docstring(nodes[0]) and nodes[0] is getattr(source.parents[nodes[0]], "body", [None])[0]:
            fail("Leave the docstring in its original location.")
    else:
        expr = next((node for node in ast.walk(source.tree) if isinstance(node, ast.expr)
                     and source.span(node) == (lo, hi) and not isinstance(getattr(node, "ctx", None), (ast.Store, ast.Del))), None)
        if expr is None:
            fail("Select an expression or consecutive complete statements.")
        nodes = [expr]
        if source.parents.get(expr) is not None and is_docstring(source.parents[expr]):
            fail("Choose an expression other than a docstring.")
    first = nodes[0]
    owner, scope, top = extraction_context(source, first)
    captures, outputs = inputs_outputs(source, nodes, owner, scope, lo, top)
    if statement:
        body = body_with_indent(source, (lo, hi), first)
        if outputs:
            body += "\n    return " + ", ".join(outputs)
    else:
        expression = source.data[lo:hi].decode("utf-8")
        body = "    return (" + expression + ")"
    line = top.lineno
    if isinstance(top, (*FUNCTION, ast.ClassDef)) and top.decorator_list:
        line = top.decorator_list[0].lineno
    declaration = f"def {name}({', '.join(captures)}):\n{body}\n\n\n"
    call = f"{name}({', '.join(captures)})"
    if outputs:
        call = ", ".join(outputs) + " = " + call
    position = source.at(line)
    if position == lo:
        return source.validated(source.rewrite([(lo, hi, declaration + call)]))
    return source.validated(source.rewrite([(position, position, declaration), (lo, hi, call)]))


def notebook_cells(raw):
    notebook = json.loads(raw)
    if not isinstance(notebook, dict) or notebook.get("nbformat") != 4 or not isinstance(notebook.get("cells"), list):
        fail("Open a valid nbformat 4 notebook.")
    if len(notebook["cells"]) > 512:
        fail("Split notebooks with more than 512 cells before converting.")
    return notebook["cells"]


def cell_text(cell):
    body = cell.get("source", "")
    if isinstance(body, list) and all(isinstance(line, str) for line in body):
        return "".join(body)
    if isinstance(body, str):
        return body
    fail("A notebook cell has invalid source text.")


def comment_lines(text):
    return "\n".join("# " + line if line else "#" for line in text.splitlines())


def safe_python_cell(text):
    lines = text.splitlines()
    if next((line.lstrip() for line in lines if line.strip()), "").startswith("%%"):
        return comment_lines(text)
    protected = set()
    tokens = tokenize.generate_tokens(io.StringIO(text).readline)
    try:
        for token in tokens:
            if token.type == tokenize.STRING:
                protected.update(range(token.start[0] + 1, token.end[0] + 1))
    except (tokenize.TokenError, IndentationError):
        pass
    for index, line in enumerate(lines, 1):
        content = line.lstrip()
        if index not in protected and (content.startswith(("%", "!", "?")) or re.fullmatch(r"[A-Za-z_][\w.]*\?{1,2}", content)):
            lines[index - 1] = line[:len(line) - len(content)] + "# " + content
    return "\n".join(lines)


def notebook_to_python(source):
    notebook = notebook_cells(source.text)
    if any(not isinstance(cell, dict) or cell.get("cell_type") not in {"code", "markdown", "raw"}
           for cell in notebook):
        fail("The notebook contains an unsupported cell type.")
    cells = []
    for cell in notebook:
        kind = cell["cell_type"]
        text = cell_text(cell)
        if kind == "code":
            cells.append("# %%\n" + safe_python_cell(text))
        else:
            cells.append(f"# %% [{kind}]\n" + comment_lines(text))
    output = "\n\n".join(cells) + "\n"
    try:
        return source.validated(output)
    except SyntaxError as error:
        fail(f"The notebook contains code that needs a notebook runtime or correction before conversion. {error.msg} (generated line {error.lineno}).")


def python_to_notebook(source):
    separators = []
    try:
        for token in tokenize.generate_tokens(io.StringIO(source.text).readline):
            if token.type != tokenize.COMMENT or token.start[1] != 0:
                continue
            match = re.fullmatch(r"#\s*%%(?:\s*\[(markdown|raw)\])?(?:\s+.*)?", token.string)
            if match:
                separators.append((token.start[0] - 1, match[1] or "code"))
    except (tokenize.TokenError, IndentationError):
        # Preserve half-written Python as one cell instead of misreading literal text as markers.
        separators.clear()
    lines = source.text.splitlines(keepends=True)
    cells = []
    start, kind = 0, "code"
    for end, next_kind in separators + [(len(lines), None)]:
        contents = lines[start:end]
        if contents or not cells and next_kind is None or start > 0:
            if kind != "code":
                contents = [line[2:] if line.startswith("# ") else line[1:] if line.startswith("#") else line for line in contents]
            cell = {"id": uuid.uuid4().hex[:8], "cell_type": kind, "metadata": {}, "source": contents}
            if kind == "code":
                cell.update(outputs=[], execution_count=None)
            cells.append(cell)
        start, kind = end + 1, next_kind
    version = f"{sys.version_info.major}.{sys.version_info.minor}"
    notebook = {
        "cells": cells, "metadata": {
            "kernelspec": {"display_name": "Python 3", "language": "python", "name": "python3"},
            "language_info": {"name": "python", "file_extension": ".py", "version": version},
        }, "nbformat": 4, "nbformat_minor": 5,
    }
    return json.dumps(notebook, ensure_ascii=False, indent=1) + "\n"


def generate_test(source):
    tree = source.parse()
    framework = source.details.lower() or "pytest"
    if framework not in {"pytest", "unittest"}:
        fail("Choose pytest or unittest.")
    if source.path.stem == "__init__":
        parts = [source.path.parent.name]
        package = source.path.parent.parent
    else:
        parts = [source.path.stem]
        package = source.path.parent
    while package != source.root and (package / "__init__.py").is_file():
        parts.insert(0, package.name)
        package = package.parent
    if not all(name.isidentifier() and not keyword.iskeyword(name) for name in parts):
        fail("The source path must be importable as a Python module to generate a test.")
    candidates = [node for node in tree.body if isinstance(node, (*FUNCTION, ast.ClassDef)) and not node.name.startswith("_")]
    candidate = next((node for node in candidates if source.span(node)[0] <= source.start <= source.span(node)[1]), None)
    if candidate is None and len(candidates) == 1:
        candidate = candidates[0]
    module = ".".join(parts)
    if candidate is not None:
        imported = f"from {module} import {candidate.name}"
        symbol = candidate.name
    else:
        imported = f"import {module} as target_module"
        symbol = "target_module"
    test = re.sub(r"(?<=[a-z0-9])(?=[A-Z])", "_", candidate.name if candidate is not None else parts[-1]).lower()
    if framework == "unittest":
        return f"import unittest\n\n{imported}\n\n\nclass TestGenerated(unittest.TestCase):\n    def test_{test}(self):\n        # Exercise {symbol} and verify the result.\n        self.fail('Add assertions for {symbol}')\n"
    return f"{imported}\n\n\ndef test_{test}():\n    # Exercise {symbol} and verify the result.\n    raise NotImplementedError('Add assertions for {symbol}')\n"


def adjust_relative_imports(source, to_package):
    tree = source.parse()
    name = source.path.stem if to_package else source.path.parent.name
    if not name.isidentifier() or keyword.iskeyword(name):
        fail("Choose a module or package with a valid Python import name.")
    context_names = {"__file__", "__path__", "__package__", "__spec__", "__loader__", "import_module", "__import__"}
    for node in ast.walk(tree):
        if isinstance(node, ast.Name) and node.id in context_names or isinstance(node, ast.Attribute) and node.attr in context_names:
            fail("This code depends on its module path or dynamic imports. Adjust those references before converting.")
    edits = []
    for node in ast.walk(tree):
        if isinstance(node, ast.ImportFrom) and node.level:
            if not to_package and node.level == 1:
                fail("Move or update relative imports that refer directly to the package before converting.")
            begin, end = source.span(node)
            match = re.match(rb"from[ \t]+(\.+)", source.data[begin:end])
            if not match or len(match[1]) != node.level:
                fail("Put relative import prefixes on the same line as 'from' before converting.")
            replacement = "." * (node.level + (1 if to_package else -1))
            edits.append((begin + match.start(1), begin + match.end(1), replacement))
    return source.validated(source.rewrite(edits))


def main():
    request = json.load(sys.stdin)
    source = Snapshot(request)
    handlers = {
        "attribute": introduce_attribute,
        "extract": extract_function,
        "to_python": notebook_to_python,
        "to_notebook": python_to_notebook,
        "test": generate_test,
        "to_package": lambda source: adjust_relative_imports(source, True),
        "to_module": lambda source: adjust_relative_imports(source, False),
    }
    try:
        result = {"text": handlers[request["action"]](source)}
    except (Unsupported, ValueError, UnicodeError, RecursionError) as error:
        result = {"error": str(error)}
    except SyntaxError as error:
        result = {"error": f"Fix Python syntax or select a simpler source fragment. {error.msg} (line {error.lineno})."}
    print(json.dumps(result, ensure_ascii=True))


if __name__ == "__main__":
    main()
