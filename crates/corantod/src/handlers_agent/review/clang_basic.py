"""Build the checked-out revision. Keep generated files out of the source tree."""
import os
import subprocess
import tempfile
from pathlib import Path

with tempfile.TemporaryDirectory() as scratch:
    build = Path(scratch)
    jobs = min(16, os.cpu_count() or 1)
    print("Configuring Clang BasicTests", flush=True)
    subprocess.run([
        "cmake", "-S", "llvm", "-B", scratch, "-G", "Ninja",
        "-DCMAKE_C_COMPILER=clang", "-DCMAKE_CXX_COMPILER=clang++",
        "-DCMAKE_BUILD_TYPE=Release", "-DCMAKE_CXX_FLAGS_RELEASE=-O0",
        "-DCMAKE_C_FLAGS_RELEASE=-O0", "-DLLVM_ENABLE_ASSERTIONS=ON",
        "-DLLVM_ENABLE_PROJECTS=clang", "-DLLVM_TARGETS_TO_BUILD=Native",
        "-DLLVM_USE_LINKER=lld", "-DLLVM_INCLUDE_TESTS=ON",
        "-DLLVM_ENABLE_BINDINGS=OFF", "-DLLVM_ENABLE_BENCHMARKS=OFF",
    ], check=True)
    subprocess.run(["cmake", "--build", scratch, "--target", "BasicTests",
                    "--parallel", str(jobs)], check=True)
    print("Running Clang BasicTests", flush=True)
    subprocess.run([str(build / "tools/clang/unittests/Basic/BasicTests")], check=True)
