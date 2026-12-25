"""Summarize a Windows process's resident pages by allocation and mapped file.

Usage: python scripts/windows_memory_map.py PID
Requires permission to query the target process. Read-only; no trimming.
"""
import ctypes as c
from ctypes import wintypes as w
import collections
import sys

k = c.WinDLL('kernel32', use_last_error=True)
p = c.WinDLL('psapi', use_last_error=True)

IS_64BIT = c.sizeof(c.c_void_p) == 8
ERROR_INVALID_PARAMETER = 87

class MBI(c.Structure):
    _fields_ = (
        [('base', c.c_void_p), ('allocation_base', c.c_void_p),
         ('allocation_protect', w.DWORD), ('partition', w.WORD),
         ('region_size', c.c_size_t), ('state', w.DWORD),
         ('protect', w.DWORD), ('kind', w.DWORD)]
        if IS_64BIT else
        [('base', c.c_void_p), ('allocation_base', c.c_void_p),
         ('allocation_protect', w.DWORD),
         ('region_size', c.c_size_t), ('state', w.DWORD),
         ('protect', w.DWORD), ('kind', w.DWORD)]
    )

class WSE(c.Structure):
    _fields_ = [('address', c.c_void_p), ('attributes', c.c_size_t)]

k.OpenProcess.argtypes = [w.DWORD, w.BOOL, w.DWORD]
k.OpenProcess.restype = w.HANDLE
k.VirtualQueryEx.argtypes = [w.HANDLE, c.c_void_p, c.POINTER(MBI), c.c_size_t]
k.VirtualQueryEx.restype = c.c_size_t
p.QueryWorkingSetEx.argtypes = [w.HANDLE, c.c_void_p, w.DWORD]
p.GetMappedFileNameW.argtypes = [w.HANDLE, c.c_void_p, w.LPWSTR, w.DWORD]
k.CloseHandle.argtypes = [w.HANDLE]

handle = k.OpenProcess(0x0400 | 0x0010, False, int(sys.argv[1]))
if not handle:
    raise c.WinError(c.get_last_error())
totals = collections.Counter()
resident = collections.Counter()
allocation = collections.Counter()
address = 0
page = 4096
try:
    while True:
        mbi = MBI()
        if not k.VirtualQueryEx(handle, address, c.byref(mbi), c.sizeof(mbi)):
            err = c.get_last_error()
            if err != ERROR_INVALID_PARAMETER:
                raise c.WinError(err)
            break
        base = mbi.base or 0
        end = base + mbi.region_size
        if end <= address:
            break
        address = end
        if mbi.state != 0x1000:
            continue
        kind = {0x20000: 'private', 0x40000: 'mapped', 0x1000000: 'image'}.get(mbi.kind, hex(mbi.kind))
        name = kind
        if kind != 'private':
            buf = c.create_unicode_buffer(2048)
            if p.GetMappedFileNameW(handle, base, buf, len(buf)):
                name = kind + ' ' + buf.value
        totals[name] += mbi.region_size
        # Query in bounded batches to avoid allocating a buffer for large reservations.
        for start in range(base, end, page * 16384):
            count = min(16384, (end - start + page - 1) // page)
            entries = (WSE * count)()
            for i in range(count):
                entries[i].address = start + i * page
            if not p.QueryWorkingSetEx(handle, entries, c.sizeof(entries)):
                raise c.WinError(c.get_last_error())
            present = sum(1 for item in entries if item.attributes & 1) * page
            resident[name] += present
            allocation[(kind, mbi.allocation_base or 0)] += present
finally:
    k.CloseHandle(handle)

print('Resident by mapping:')
for name, size in resident.most_common(30):
    print(f'{size / 1048576:8.1f} MiB  {name}')
print(f'Total resident: {sum(resident.values()) / 1048576:.1f} MiB')
print('Largest allocations:')
for (kind, base), size in allocation.most_common(20):
    print(f'{size / 1048576:8.1f} MiB  {kind} 0x{base:x}')
