"""Generate test references from MPFR, with directed endpoints that truncate identically."""
import ctypes as C
from hashlib import sha256
from pathlib import Path

mpfr = C.CDLL('libmpfr.so.6')
class MPFR(C.Structure):
    _fields_ = [('precision', C.c_long), ('sign', C.c_int), ('exponent', C.c_long), ('digits', C.POINTER(C.c_ulong))]

def fun(name, restype, *argtypes):
    f = getattr(mpfr, 'mpfr_'+name)
    f.restype = restype
    f.argtypes = argtypes
    return f

p = C.POINTER(MPFR)
init2 = fun('init2',None,p,C.c_long)
clear = fun('clear',None,p)
const_pi = fun('const_pi',C.c_int,p,C.c_int)
get_str = fun('get_str',C.c_void_p,C.c_void_p,C.POINTER(C.c_long),C.c_int,C.c_size_t,p,C.c_int)
version = fun('get_version',C.c_char_p)
RNDU, RNDD = 2, 3

def bound(n, rounding):
    x = MPFR()
    bits = n*3322//1000+256
    init2(C.byref(x), bits)
    try:
        sign = const_pi(C.byref(x), rounding)
        assert (sign > 0 if rounding == RNDU else sign < 0)
        decimal = C.create_string_buffer(n+4)
        exponent = C.c_long()
        addr = get_str(decimal,C.byref(exponent),10,n+1,C.byref(x),RNDD)
        assert addr == C.addressof(decimal) and exponent.value == 1
        value = decimal.value
        assert len(value) == n+1 and value.startswith(b'3') and value.isdigit()
        return value
    finally:
        clear(C.byref(x))
    
def exact(n):
    lo = bound(n, RNDD)
    hi = bound(n, RNDU)
    assert lo == hi
    return lo

if __name__ == '__main__':
    print('MPFR', version().decode())
    target = 1_000_000
    million = exact(target)
    print(million[:80],million[-80:])
    sums = []
    for n in (0,1,2,3,4,32,50,99,100,256,1000,4096,10_000,100_000,target):
        val = exact(n) if n != target else million
        assert val == million[:n+1]
        data = (b'3.'+val[1:] if n else b'3')+b'\n'
        digest = sha256(data).hexdigest()
        sums.append(f'{n} {digest}\n')
        if n in (1000, target):
            Path(f'pi-{n}.txt').write_bytes(data)
    Path('testsums.txt').write_bytes(''.join(sums).encode('ascii'))
