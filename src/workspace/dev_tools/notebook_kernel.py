import contextlib
import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import time

from jupyter_client import BlockingKernelClient
from jupyter_client.connect import write_connection_file
from jupyter_client.kernelspec import KernelSpecManager


def execute(client, source):
    message_id = client.execute(source, allow_stdin=False)
    outputs = []
    count = None
    deadline = time.monotonic() + 120
    remaining = 512 * 1024
    while True:
        wait = deadline - time.monotonic()
        if wait <= 0:
            raise TimeoutError("The kernel did not finish in two minutes.")
        message = client.get_iopub_msg(timeout=wait)
        if message.get("parent_header", {}).get("msg_id") != message_id:
            continue
        kind = message["msg_type"]
        content = message["content"]
        if kind == "status" and content["execution_state"] == "idle":
            return {"outputs": outputs, "execution_count": count}
        if kind == "execute_input":
            count = content["execution_count"]
            continue
        if kind == "clear_output":
            outputs.clear()
            continue
        if kind == "stream":
            output = {"name": content["name"], "text": content["text"]}
        elif kind == "error":
            output = {key: content[key] for key in ("ename", "evalue", "traceback")}
        elif kind in ("display_data", "execute_result"):
            output = {key: content[key] for key in ("data", "metadata")}
            if kind == "execute_result":
                output["execution_count"] = content["execution_count"]
        else:
            continue
        output["output_type"] = kind
        size = len(json.dumps(output))
        if len(outputs) < 1024 and size <= remaining:
            outputs.append(output)
            remaining -= size
        elif remaining > 0:
            outputs.append({"output_type": "stream", "name": "stderr", "text": "Cell output reached Sill’s size limit."})
            remaining = 0


SNAPSHOT = """
def snapshot(namespace):
    import itertools
    import math
    import json

    def simple(value):
        if type(value) is str:
            return value[:180]
        if type(value) is bool or value is None:
            return value
        if type(value) is int:
            return str(value) if value.bit_length() <= 60 else "<large int>"
        if type(value) is float:
            return value if math.isfinite(value) else str(value)
        return "<" + type(value).__name__[:40] + ">"

    def table(value):
        kind = type(value)
        if kind.__name__ == "DataFrame" and kind.__module__.startswith("pandas."):
            sample = value.iloc[:30, :12]
            return [simple(column) for column in sample.columns], [[simple(cell) for cell in row] for row in sample.itertuples(index=False, name=None)]
        if kind.__name__ == "ndarray" and kind.__module__ == "numpy" and value.ndim == 2:
            sample = value[:30, :12].tolist()
            return [str(column + 1) for column in range(min(value.shape[1], 12))], [[simple(cell) for cell in row] for row in sample]
        if kind is dict:
            return ["Key", "Value"], [[simple(key), simple(cell)] for key, cell in itertools.islice(value.items(), 30)]
        if kind in (list, tuple):
            sample = value[:30]
            if sample and all(type(row) in (list, tuple) for row in sample):
                width = min(max(map(len, sample)), 12)
                return [str(column + 1) for column in range(width)], [[simple(cell) for cell in row[:width]] for row in sample]
            return ["Value"], [[simple(cell)] for cell in sample]
        return [], []

    rows = []
    remaining = 128 * 1024
    for name in sorted(name for name in list(namespace)[:500] if type(name) is str and not name.startswith("_"))[:120]:
        value = namespace[name]
        row = {"name": name[:120], "type": type(value).__name__[:70], "summary": simple(value)}
        if type(value) in (dict, list, tuple):
            row["summary"] = str(len(value)) + " items"
        if len(rows) < 70:
            try:
                columns, values = table(value)
                if columns:
                    row["columns"], row["rows"] = columns, values
            except Exception:
                pass
        size = len(json.dumps(row, ensure_ascii=True))
        if size > remaining:
            break
        remaining -= size
        rows.append(row)
    return json.dumps(rows, ensure_ascii=True)

"""

def inspect_kernel(client):
    import ast
    expression = "(lambda scope: exec(" + repr(SNAPSHOT) + ", scope) or scope['snapshot'](get_ipython().user_ns))({})"
    message_id = client.execute("", silent=True, store_history=False, user_expressions={"sill": expression}, allow_stdin=False)
    deadline = time.monotonic() + 15
    while True:
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            raise TimeoutError("The kernel did not return its variables.")
        message = client.get_shell_msg(timeout=remaining)
        if message.get("parent_header", {}).get("msg_id") != message_id:
            continue
        result = message["content"].get("user_expressions", {}).get("sill", {})
        if result.get("status") != "ok":
            raise RuntimeError("The current kernel cannot inspect Python variables.")
        encoded = result["data"]["text/plain"]
        if len(encoded) > 1024 * 1024:
            raise ValueError("The variable snapshot exceeds its output limit.")
        return json.loads(ast.literal_eval(encoded))

def main():
    result = Path(sys.argv[1])
    kernel_name = sys.argv[2]
    connection_file = str(result.with_name("kernel.json"))
    write_connection_file(connection_file, key=os.urandom(32).hex().encode("ascii"))
    spec = KernelSpecManager().get_kernel_spec(kernel_name)
    command = [arg.replace("{connection_file}", connection_file) for arg in spec.argv]
    if kernel_name == "python3":
        command[0] = sys.executable
    environment = dict(os.environ, **{key: os.path.expandvars(value) for key, value in spec.env.items()})
    proc = subprocess.Popen(command, env=environment, stdin=subprocess.DEVNULL)
    client = BlockingKernelClient(connection_file=connection_file)
    client.load_connection_file()
    client.start_channels()
    try:
        client.wait_for_ready(timeout=20)
        for line in sys.stdin:
            request = json.loads(line)
            inspecting = request.get("inspect") is True
            response_file = result.with_name("inspect.json") if inspecting else result
            try:
                reply = {"variables": inspect_kernel(client)} if inspecting else execute(client, request["source"])
            except Exception as error:
                reply = {"error": str(error) or "The notebook kernel did not respond."}
                if not inspecting:
                    with contextlib.suppress(Exception):
                        proc.send_signal(signal.SIGINT)
            partial = response_file.with_suffix(".tmp")
            partial.write_text(json.dumps(reply), encoding="utf-8")
            os.replace(partial, response_file)
    finally:
        client.stop_channels()
        if proc.poll() is None:
            proc.terminate()
            try:
                proc.wait(timeout=2)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait()


if __name__ == "__main__":
    main()
