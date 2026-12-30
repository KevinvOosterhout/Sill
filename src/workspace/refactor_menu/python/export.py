"""Render a notebook snapshot to a bounded, isolated staging directory."""

import contextlib
import json
import os
import pathlib
import sys


def filename(name):
    if (
        not isinstance(name, str) or not name or len(name.encode("utf-8")) > 180
        or name in (".", "..") or any(char in '/\\:\0' or ord(char) < 32 for char in name)
        or name.endswith((".", " "))
    ):
        raise ValueError("The notebook contains an invalid attachment or output filename.")
    return name


def safe_notebook(document):
    if not isinstance(document, dict) or document.get("nbformat") != 4 or not isinstance(document.get("cells"), list):
        raise ValueError("Open a valid nbformat 4 notebook.")
    if len(document["cells"]) > 512:
        raise ValueError("Split notebooks with more than 512 cells before exporting.")
    attachments = {}
    for cell in document["cells"]:
        for name, value in cell.get("attachments", {}).items():
            filename(name)
            if name in attachments and attachments[name] != value:
                raise ValueError(f"Rename duplicate attachments named {name!r} before exporting.")
            attachments[name] = value
        for output in cell.get("outputs", []):
            value = output.get("metadata", {}).get("filename")
            if value is not None:
                filename(value)



def exporter_name(notebook, requested):
    if requested != "script":
        return requested
    language = notebook.metadata.get("language_info")
    if not isinstance(language, dict):
        return requested
    # Exporter names from notebook metadata must not load arbitrary local plugins.
    language.pop("nbconvert_exporter", None)
    name = language.get("name")
    if isinstance(name, str) and name.lower() == "python":
        return "python"
    language.pop("name", None)
    return requested

def make_export(request):
    import nbformat
    from nbconvert.exporters import get_exporter
    from nbconvert.preprocessors import ExecutePreprocessor
    from traitlets.config import Config

    safe_notebook(json.loads(request["source"]))
    notebook = nbformat.reads(request["source"], as_version=4)
    nbformat.validate(notebook)
    stem = filename(request["name"])
    folder = filename(stem + "_files")
    attachment_folder = filename(stem + "_attachments")
    config = Config()
    config.ExtractAttachmentsPreprocessor.use_separate_dir = True
    config.ExecutePreprocessor.enabled = False
    config.WebPDFExporter.allow_chromium_download = False
    config.HTMLExporter.sanitize_html = True
    config.PDFExporter.latex_command = ["xelatex", "-no-shell-escape", "-interaction=nonstopmode", "{filename}"]
    os.environ["openin_any"] = "p"
    os.environ["openout_any"] = "p"
    options = {"config": config}
    if request["template"] is not None:
        options["template_name"] = request["template"]
    exporter = get_exporter(exporter_name(notebook, request["exporter"]))(**options)
    for preprocessor in getattr(exporter, "_preprocessors", []):
        if isinstance(preprocessor, ExecutePreprocessor):
            preprocessor.enabled = False
    resources = {"unique_key": stem, "output_files_dir": folder, "metadata": {"name": stem}}
    output, resources = exporter.from_notebook_node(notebook, resources=resources)
    suffix = resources.get("output_extension") or exporter.file_extension
    if not isinstance(suffix, str) or not suffix.startswith("."):
        raise ValueError("The exporter did not provide an output file extension.")

    files = {filename(stem + suffix): output}
    for key in ("outputs", "attachments"):
        for relative, content in resources.get(key, {}).items():
            parts = relative.replace(os.sep, "/").split("/")
            for part in parts:
                filename(part)
            if len(parts) < 2 or parts[0] not in {folder, attachment_folder}:
                raise ValueError("An exported attachment would leave its output folder.")
            if relative in files:
                raise ValueError("The exporter produced duplicate filenames.")
            files[relative] = content
    if len(files) > 96:
        raise ValueError("The notebook export contains more than 96 output files.")

    base = pathlib.Path(request["output"])
    total = 0
    for relative, content in files.items():
        data = content.encode("utf-8") if isinstance(content, str) else content
        total += len(data)
        if total > 16 * 1024 * 1024:
            raise ValueError("The notebook export exceeds 16 MiB.")
        target = base / relative
        target.parent.mkdir(parents=True, exist_ok=True)
        with target.open("xb") as stream:
            stream.write(data)
    return list(files)


if __name__ == "__main__":
    try:
        with contextlib.redirect_stdout(sys.stderr):
            paths = make_export(json.load(sys.stdin))
        print(json.dumps(paths, ensure_ascii=True))
    except Exception as error:
        sys.exit(f"{type(error).__name__}: {error}")
