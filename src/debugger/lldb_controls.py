"""Private LLDB console commands. Parameters arrive as serialized JSON."""

import json
import uuid


def selected_process_thread(thread_id):
    process = lldb.debugger.GetSelectedTarget().GetProcess()
    thread = process.GetThreadByID(thread_id)
    if not thread.IsValid():
        raise RuntimeError("The selected debugger thread is gone.")
    return process, thread


def control_threads(parameters):
    selected = parameters["thread"]
    process, thread = selected_process_thread(selected)
    others = parameters["operation"] == "suspendOthers"
    suspend = parameters["operation"] != "resume"
    if others:
        targets = [candidate for candidate in process if candidate.GetThreadID() != selected]
    else:
        targets = [thread]
    changed = []
    for candidate in targets:
        thread_id = candidate.GetThreadID()
        if candidate.IsSuspended() == suspend:
            if not suspend:
                changed.append(thread_id)
            continue
        applied = candidate.Suspend() if suspend else candidate.Resume()
        if applied:
            changed.append(thread_id)
    print("SILL_THREAD_IDS=" + ",".join(map(str, changed)))


def force_step_into(parameters):
    _, thread = selected_process_thread(parameters["thread"])
    result = lldb.SBCommandReturnObject()
    command = "thread step-in -a false -r ^$ " + str(thread.GetIndexID())
    lldb.debugger.GetCommandInterpreter().HandleCommand(command, result)
    if not result.Succeeded():
        raise RuntimeError(result.GetError())
    print("SILL_STEP_OK")


def reload_natvis(parameters):
    debugger = lldb.debugger
    prefix = "sill-natvis-"
    name = prefix + uuid.uuid4().hex
    category = debugger.CreateCategory(name)
    try:
        for name_pattern, is_regex, display in parameters["summaries"]:
            summary = lldb.SBTypeSummary.CreateWithSummaryString(display)
            specifier = lldb.SBTypeNameSpecifier(name_pattern, is_regex)
            if not summary.IsValid() or not category.AddTypeSummary(specifier, summary):
                raise RuntimeError("LLDB rejected a Natvis type summary.")
        category.SetEnabled(True)
    except Exception:
        debugger.DeleteCategory(name)
        raise
    old_categories = [
        debugger.GetCategoryAtIndex(index).GetName() for index in range(debugger.GetNumCategories())
    ]
    for old in old_categories:
        if old and old.startswith(prefix) and old != name:
            debugger.DeleteCategory(old)
    print("SILL_NATVIS_OK")


parameters = json.loads(payload)
if parameters["operation"] == "stepInto":
    force_step_into(parameters)
elif parameters["operation"] == "natvis":
    reload_natvis(parameters)
else:
    control_threads(parameters)
