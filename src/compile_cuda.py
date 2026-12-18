"""Rebuild and syntax-check cuda.ptx on Linux x86_64. No GPU required.

python3 -m pip install --target /tmp/piforge-cuda nvidia-cuda-nvrtc-cu12==12.4.127 nvidia-cuda-nvcc-cu12==12.4.131
PIFORGE_CUDA_PACKAGES=/tmp/piforge-cuda python3 src/compile_cuda.py
"""
import ctypes as c
import os
from pathlib import Path
import subprocess
import tempfile

src = Path(__file__).resolve().parent
root = Path(os.environ["PIFORGE_CUDA_PACKAGES"]) / "nvidia"
lib = root / "cuda_nvrtc/lib"
for builtins in sorted(lib.glob("libnvrtc-builtins.so*")):
    c.CDLL(str(builtins), mode=c.RTLD_GLOBAL)
nv = c.CDLL(str(lib / "libnvrtc.so.12"))
nv.nvrtcGetErrorString.restype = c.c_char_p
prog = c.c_void_p()
source = (src / "cuda.cu").read_bytes()
headers = (c.c_char_p * 1)((src / "ntt.cl").read_bytes())
names = (c.c_char_p * 1)(b"ntt.cl")
options = (c.c_char_p * 2)(b"--std=c++14", b"--gpu-architecture=compute_75")


def require(status):
    if status:
        raise RuntimeError(nv.nvrtcGetErrorString(status).decode())


def read_result(size_fn, getter):
    size = c.c_size_t()
    require(size_fn(prog, c.byref(size)))
    buf = c.create_string_buffer(size.value)
    require(getter(prog, buf))
    return buf.value


require(nv.nvrtcCreateProgram(c.byref(prog), source, b"cuda.cu", 1, headers, names))
try:
    result = nv.nvrtcCompileProgram(prog, len(options), options)
    print(read_result(nv.nvrtcGetProgramLogSize, nv.nvrtcGetProgramLog).decode())
    require(result)
    ptx = read_result(nv.nvrtcGetPTXSize, nv.nvrtcGetPTX)
finally:
    require(nv.nvrtcDestroyProgram(c.byref(prog)))

assembler = root / "cuda_nvcc/bin/ptxas"
with tempfile.TemporaryDirectory() as tmp:
    path = Path(tmp) / "cuda.ptx"
    path.write_bytes(ptx)
    subprocess.run([assembler, "-v", "-arch=sm_75", path, "-o", path.with_suffix(".cubin")], check=True)
    subprocess.run([assembler, "-v", "-arch=sm_89", path, "-o", path.with_suffix(".cubin")], check=True)
(src / "cuda.ptx").write_bytes(ptx)
print("Validated CUDA kernels and wrote", len(ptx), "bytes")
