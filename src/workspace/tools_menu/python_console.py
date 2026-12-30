def __sill_run(request):
    import json
    from pathlib import Path
    from textwrap import dedent
    import sys

    file = Path(request)
    with file.open(encoding="utf-8") as stream:
        source = json.load(stream)
    file.unlink()
    text = "\n" * (source["line"] - 1) + dedent(source["text"])
    namespace = globals()
    try:
        expression = compile(text, source["path"], "eval")
    except SyntaxError:
        exec(compile(text, source["path"], "exec"), namespace)
    else:
        sys.displayhook(eval(expression, namespace))


try:
    import readline as __sill_readline
    import rlcompleter as __sill_completer
    __sill_readline.set_completer(__sill_completer.Completer(globals()).complete)
    __sill_libedit = (getattr(__sill_readline, "backend", "") == "editline"
                      or "libedit" in (__sill_readline.__doc__ or ""))
    __sill_readline.parse_and_bind("bind ^I rl_complete" if __sill_libedit else "tab: complete")
except ImportError:
    pass
