"""Generate SHA-256 test vectors for truncated e, ln(2), and ln(10).

Run with Python 3 on 64-bit Linux with libmpfr.so.6. Only constants.txt is
written. Each hash covers the integer digit, decimal point if applicable,
the requested number of places, and a single LF.
"""
import ctypes as C
from hashlib import sha256
from pathlib import Path

from generate import MPFR, RNDD, RNDU, clear, fun, get_str, init2, p, version

set_ui = fun("set_ui", C.c_int, p, C.c_ulong, C.c_int)
exp = fun("exp", C.c_int, p, p, C.c_int)
log = fun("log", C.c_int, p, p, C.c_int)
PLACES = (0, 1, 50, 99_999, 100_001, 1_000_000)


def bound(name, places, rounding):
    op, arg, exponent = {
        "e": (exp, 1, 1),
        "ln2": (log, 2, 0),
        "ln10": (log, 10, 1),
    }[name]
    x = MPFR()
    init2(C.byref(x), places * 3322 // 1000 + 256)
    try:
        if set_ui(C.byref(x), arg, RNDD) != 0:
            raise ArithmeticError("Input integer was not represented exactly")
        direction = op(C.byref(x), C.byref(x), rounding)
        if (rounding == RNDU and direction <= 0) or (rounding == RNDD and direction >= 0):
            raise ArithmeticError("Unexpected MPFR rounding direction")
        # Convert both endpoints towards minus infinity. A value in (0,1)
        # such as ln(2) has no integer digit in MPFR's significand.
        n = places + exponent
        out = C.create_string_buffer(n + 2)
        point = C.c_long()
        addr = get_str(out, C.byref(point), 10, n, C.byref(x), RNDD)
        if addr != C.addressof(out) or point.value != exponent:
            raise ArithmeticError("Unexpected MPFR decimal exponent")
        digits = out.value
        if len(digits) != n or not digits.isdigit():
            raise ArithmeticError("Invalid MPFR decimal digits")
        return digits if exponent else b"0" + digits
    finally:
        clear(C.byref(x))


def main():
    print("MPFR", version().decode())
    lines = []
    for name in ("e", "ln2", "ln10"):
        lower = bound(name, max(PLACES), RNDD)
        upper = bound(name, max(PLACES), RNDU)
        # Identical truncated endpoints also certify every shorter prefix.
        if lower != upper:
            raise ArithmeticError(f"Insufficient precision for {name}")
        for n in PLACES:
            digits = lower[:1] + (b"." + lower[1 : n + 1] if n else b"")
            digest = sha256(digits + b"\n").hexdigest()
            lines.append(f"{name} {n} {digest}\n")
    Path(__file__).with_name("constants.txt").write_bytes("".join(lines).encode("ascii"))


if __name__ == "__main__":
    main()
