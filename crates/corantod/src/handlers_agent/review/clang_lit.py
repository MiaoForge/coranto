"""Use an existing Clang toolchain with the checked-out test suite only."""
import os
from pathlib import Path
import sys
import tempfile

build = Path(sys.argv.pop(1))
root = Path.cwd()
suite = root / 'clang/test/lit.cfg.py'
site = build / 'tools/clang/test/lit.site.cfg.py'
sys.path.insert(0, str(root / 'llvm/utils/lit'))
from lit.main import main

# Retain the configured host, targets and binary paths, while isolating test
# outputs and loading the PR's lit.cfg.py rather than the builder's sources.
with tempfile.TemporaryDirectory() as tmp:
    local = Path(tmp) / 'lit.site.cfg.py'
    prefix, marker, _ = site.read_text().rpartition('lit_config.load_config(')
    if not marker:
        sys.exit('Unsupported Clang lit.site.cfg.py')
    # Older generated sites predate this lit feature flag. Use the actual
    # configured build header, never infer the feature from the host OS.
    header = build / 'include/llvm/Config/config.h'
    if 'config.have_libedit =' not in prefix and header.is_file():
        for line in header.read_text().splitlines():
            if line.startswith('#define HAVE_LIBEDIT '):
                prefix += f'\nconfig.have_libedit = {line.split()[2]!r}\n'
                break
            if line.strip() == '/* #undef HAVE_LIBEDIT */':
                prefix += '\nconfig.have_libedit = 0\n'
                break
    local.write_text(
        f'__file__ = {str(site)!r}\n' + prefix +
        f'\nconfig.clang_src_dir = {str(root / "clang")!r}\n'
        f'config.llvm_src_root = {str(root / "llvm")!r}\n'
        f'config.clang_obj_root = {tmp!r}\n'
        f'lit_config.load_config(config, {str(suite)!r})\n'
    )
    main({'config_map': {os.path.normcase(str(suite)): str(local)}, 'build_mode': '.'})
