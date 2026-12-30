import ast
import io
import json
from pathlib import Path
import sys
import tokenize


def move(request):
    try:
        from rope.base.change import ChangeContents
        from rope.base.project import Project
        from rope.refactor.move import MoveGlobal, create_move
    except ImportError as error:
        raise ValueError("Install rope in the selected Python environment (for uv projects, use uv add --dev rope).") from error

    root = Path(request["root"])
    source = request["source"]
    target = request["target"]
    text = (root / source).read_text(encoding="utf-8")
    line = request["line"]
    declarations = (ast.ClassDef, ast.FunctionDef, ast.AsyncFunctionDef)
    declaration = next((node for node in ast.parse(text).body if isinstance(node, declarations)
                        and node.lineno == line), None)
    if declaration is None:
        raise ValueError("Place the caret on the declaration of a top-level class or function.")
    target_text = (root / target).read_text(encoding="utf-8")
    if any(isinstance(node, declarations) and node.name == declaration.name
           for node in ast.parse(target_text).body):
        raise ValueError(f"{declaration.name} is already declared in the destination.")
    token = next(token for token in tokenize.generate_tokens(io.StringIO(text).readline)
                 if token.start[0] == line and token.string == declaration.name)
    offset = sum(map(len, text.splitlines(keepends=True)[:line - 1])) + token.start[1]
    folders = ["src"] if (root / "src").is_dir() else []
    project = Project(str(root), ropefolder=None, source_folders=folders)
    try:
        operation = create_move(project, project.get_file(source), offset)
        if not isinstance(operation, MoveGlobal):
            raise ValueError("Rope could not resolve the declaration as a module member.")
        result = {}
        for change in operation.get_changes(project.get_file(target)).changes:
            if not isinstance(change, ChangeContents):
                raise ValueError("The move would require an unsupported file operation.")
            result[change.resource.path] = change.new_contents
        return result
    finally:
        project.close()


try:
    print(json.dumps({"changes": move(json.load(sys.stdin))}))
except Exception as error:
    print(json.dumps({"error": str(error) or type(error).__name__}))
