"""Run with isolated CPython (-I -S) in a read-only source tree.

Only this compiler writes the object store. Never import the project, run
setup hooks, or promote artifacts written by test processes.
"""
import hashlib
import importlib.util
import os
from pathlib import Path
import platform
import py_compile
import stat
import sys
import tempfile

view = Path(sys.argv[1])
store = view.parent / 'objects'
store.mkdir(exist_ok=True)
toolchain = repr((sys.version, sys.platform, platform.machine(),
                  importlib.util.MAGIC_NUMBER, sys.flags.optimize)).encode()
root = Path.cwd()
sys.pycache_prefix = str(view)
hits = built = size = visited = 0
for directory, dirs, files in os.walk(root):
    dirs[:] = [d for d in dirs if not d.startswith('.') and d not in
               ('target', 'build', 'node_modules', 'venv', '__pycache__')]
    for name in files:
        if not name.endswith('.py'):
            continue
        path = Path(directory) / name
        info = path.lstat()
        if not stat.S_ISREG(info.st_mode) or info.st_size > 2**21:
            continue
        size += info.st_size
        visited += 1
        if size > 32 * 2**20 or visited > 4096:
            break
        relative = str(path.relative_to(root))
        data = path.read_bytes()
        key = hashlib.sha256(toolchain + b'\0' + os.fsencode(relative) + b'\0' + data)
        entry = store / key.hexdigest()
        if entry.exists():
            hits += 1
        else:
            # Compile the exact bytes hashed above, even if the checkout changes.
            with tempfile.TemporaryDirectory(dir=view) as tmp:
                source = Path(tmp) / 'input'
                source.write_bytes(data)
                result = Path(tmp) / 'output'
                try:
                    py_compile.compile(str(source), str(result), relative, doraise=True,
                                       invalidation_mode=py_compile.PycInvalidationMode.CHECKED_HASH)
                except py_compile.PyCompileError:
                    continue
                os.replace(result, entry)
                built += 1
        target = Path(importlib.util.cache_from_source(str(path)))
        target.parent.mkdir(parents=True, exist_ok=True)
        os.link(entry, target)
    else:
        continue
    break

# Active views retain hard links to evicted entries.
total = 0
for info, path in sorted(((p.stat(), p) for p in store.iterdir()),
                         key=lambda pair: pair[0].st_mtime_ns, reverse=True):
    total += info.st_size
    if total > 128 * 2**20:
        path.unlink(missing_ok=True)
print(hits, built)
