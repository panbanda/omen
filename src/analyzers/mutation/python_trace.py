"""Record the files from which the tests import the modules of a mutation run.

Omen gives this file to Python as `sitecustomize` when it runs the tests without
a mutant. Python runs it at the start of each interpreter that reads PYTHONPATH.
It does not write to stdout or stderr, and it does not change a result.
"""
import os
import sys


def _start():
    directory = os.path.dirname(os.path.abspath(__file__))
    sys.path[:] = [
        entry for entry in sys.path if os.path.abspath(entry) != directory
    ]
    if sys.version_info < (3,):
        return
    with open(os.path.join(directory, "started"), "a"):
        pass
    with open(os.path.join(directory, "names"), "rb") as file:
        names = {os.fsdecode(name) for name in file.read().split(b"\0")}
    log = os.path.join(directory, "log")
    seen_files = set()
    seen_modules = set()

    def record(name, path):
        path = os.path.abspath(path)
        if (name, path) in seen_modules:
            return
        seen_modules.add((name, path))
        line = name.encode("utf-8", "replace") + b"\t" + os.fsencode(path) + b"\n"
        output = os.open(log, os.O_WRONLY | os.O_APPEND | os.O_CREAT, 0o600)
        try:
            os.write(output, line)
        finally:
            os.close(output)

    def record_modules(path):
        """Record the loaded modules, and tell if one of them has the file `path`.

        The code of a cached module can have the path of an earlier place of the
        file, so the import system gives the path. The two paths then have the
        same end.
        """
        found = False
        for module in list(sys.modules.values()):
            try:
                # The usual access can load a lazy module.
                spec = object.__getattribute__(module, "__dict__").get("__spec__")
                name, origin = spec.name, spec.origin
            except Exception:
                continue
            if not isinstance(name, str) or not isinstance(origin, str):
                continue
            if os.path.basename(origin) in names:
                record(name, origin)
                found = found or _end(origin) == _end(path)
        return found

    def on_event(event, arguments):
        if event == "exec":
            path = getattr(arguments[0], "co_filename", None)
        elif event == "cpython.run_file":
            path = arguments[0]
        else:
            return
        try:
            if not isinstance(path, str) or os.path.basename(path) not in names:
                return
            path = os.path.abspath(path)
            if path in seen_files:
                return
            seen_files.add(path)
            if event != "exec" or not record_modules(path):
                record("", path)
        except Exception:
            pass

    if hasattr(sys, "addaudithook"):
        sys.addaudithook(on_event)
    else:
        import atexit

        atexit.register(record_modules, "")


def _end(path):
    directory, name = os.path.split(path)
    return os.path.basename(directory), name


def _run_next():
    """Run the `sitecustomize` that this file hides, if there is one."""
    own = sys.modules.pop("sitecustomize", None)
    try:
        import sitecustomize  # noqa: F401
    except ImportError as error:
        if getattr(error, "name", "sitecustomize") != "sitecustomize":
            raise
    finally:
        if own is not None:
            sys.modules.setdefault("sitecustomize", own)


try:
    _start()
except Exception:
    pass
_run_next()
