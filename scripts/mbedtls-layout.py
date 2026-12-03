#!/usr/bin/env python3
"""Whether mbedtls's structures have the same layout in two builds.

`tools/tls-heap` records mbedtls's allocations on 32-bit ARM Linux and takes
them for the box's. That holds if every structure mbedtls allocates has the
size and alignment there that it has on the ESP32-S3. This compiles one file
of `sizeof` and `_Alignof` for every mbedtls structure with each build's own
compiler and flags, read from the build's `compile_commands.json`, and
compares the sizes of the symbols it defines.

    scripts/mbedtls-layout.py <device out dir> <host out dir>

Each is the `OUT_DIR` of an `mbedtls-rs-sys` build. The host build's
bindings name the structures; one the device compiler cannot size (an
opaque or configured-out type) is left out of both.
"""

import json
import re
import shlex
import struct
import subprocess
import sys
import tempfile
from pathlib import Path

HEADERS = [
    "mbedtls/ssl.h",
    "mbedtls/ssl_cache.h",
    "mbedtls/ssl_ticket.h",
    "mbedtls/x509_crt.h",
    "mbedtls/pk.h",
    "mbedtls/rsa.h",
    "mbedtls/ecp.h",
    "mbedtls/ecdh.h",
    "mbedtls/ecdsa.h",
    "mbedtls/gcm.h",
    "mbedtls/ctr_drbg.h",
    "mbedtls/entropy.h",
    "mbedtls/sha256.h",
    "mbedtls/sha512.h",
    "mbedtls/aes.h",
    "mbedtls/cipher.h",
    "mbedtls/md.h",
    "mbedtls/bignum.h",
    "mbedtls/asn1.h",
    "mbedtls/oid.h",
    "mbedtls/pem.h",
    "mbedtls/platform.h",
    "psa/crypto.h",
    # The handshake's and the record layer's own structures.
    "ssl_misc.h",
]

# Structures only the library's private headers declare, so the bindings do
# not name them.
INTERNAL = [
    "struct mbedtls_ssl_handshake_params",
    "struct mbedtls_ssl_transform",
    "mbedtls_mpi_uint",
]


def main() -> int:
    if len(sys.argv) != 3:
        print("usage: mbedtls-layout.py <device out dir> <host out dir>", file=sys.stderr)
        return 2
    device, host = (Path(a) for a in sys.argv[1:])
    names = re.findall(
        r"pub (?:struct|union) ((?:mbedtls|psa)_\w+) \{", (host / "bindings.rs").read_text()
    )
    types = sorted(set(names)) + INTERNAL

    with tempfile.TemporaryDirectory() as work:
        work = Path(work)
        types = sizeable(device, types, work)
        sizes = [layout(build, types, work) for build in (device, host)]

    differ = [t for t in sizes[0] if sizes[0][t] != sizes[1].get(t)]
    for name in differ:
        print(
            f"mbedtls-layout: {name}: {sizes[0][name]} on the device, {sizes[1].get(name)} on the host"
        )
    if differ:
        return 1
    print(f"mbedtls-layout: {len(types)} structures, the same size and alignment in both builds")
    return 0


def source(types: list[str]) -> str:
    lines = ["#define MBEDTLS_ALLOW_PRIVATE_ACCESS"]
    lines += [f'#include "{h}"' for h in HEADERS]
    for i, t in enumerate(types):
        lines.append(f"__attribute__((used)) char size_{i}[sizeof({t})];")
        lines.append(f"__attribute__((used)) char align_{i}[_Alignof({t})];")
    return "\n".join(lines) + "\n"


def command(build: Path, src: Path, obj: Path) -> list[str]:
    """The build's own command for one of mbedtls's files, on `src`."""
    database = next(build.glob("mbedtls/build/**/compile_commands.json"))
    entry = next(e for e in json.loads(database.read_text()) if e["file"].endswith("/ssl_tls.c"))
    words = shlex.split(entry["command"])
    out = []
    skip = False
    for word in words:
        if skip:
            skip = False
        elif word in ("-o", "-c", "-MF", "-MT"):
            skip = True
        elif not word.startswith("-MD"):
            out.append(word)
    library = Path(entry["file"]).parent
    return out + ["-w", "-fno-common", f"-I{library}", "-c", str(src), "-o", str(obj)]


def sizeable(build: Path, types: list[str], work: Path) -> list[str]:
    """`types` without those the build's compiler cannot size."""
    src = work / "layout.c"
    while True:
        src.write_text(source(types))
        done = subprocess.run(command(build, src, work / "probe.o"), capture_output=True, text=True)
        if done.returncode == 0:
            return types
        failed = {int(m) for m in re.findall(r"layout\.c:(\d+):\d+: error", done.stderr)}
        rejected = {(line - len(HEADERS) - 2) // 2 for line in failed if line > len(HEADERS) + 1}
        if not rejected:
            sys.exit(f"mbedtls-layout: the device compiler failed:\n{done.stderr}")
        types = [t for i, t in enumerate(types) if i not in rejected]


def layout(build: Path, types: list[str], work: Path) -> dict[str, tuple[int, int]]:
    src = work / "layout.c"
    obj = work / f"{build.parent.name}.o"
    src.write_text(source(types))
    done = subprocess.run(command(build, src, obj), capture_output=True, text=True)
    if done.returncode != 0:
        sys.exit(f"mbedtls-layout: {build} failed:\n{done.stderr}")
    symbols = elf32_symbol_sizes(obj.read_bytes())
    return {t: (symbols[f"size_{i}"], symbols[f"align_{i}"]) for i, t in enumerate(types)}


def elf32_symbol_sizes(elf: bytes) -> dict[str, int]:
    """Every symbol's size, from a little-endian 32-bit ELF object."""
    if elf[:4] != b"\x7fELF" or elf[4] != 1 or elf[5] != 1:
        sys.exit("mbedtls-layout: not a little-endian 32-bit ELF object")
    shoff = struct.unpack_from("<I", elf, 0x20)[0]
    shentsize, shnum = struct.unpack_from("<HH", elf, 0x2E)
    sections = [struct.unpack_from("<10I", elf, shoff + i * shentsize) for i in range(shnum)]
    symtab = next(s for s in sections if s[1] == 2)
    strtab = sections[symtab[6]]
    sizes = {}
    for offset in range(symtab[4], symtab[4] + symtab[5], 16):
        name, _value, size = struct.unpack_from("<III", elf, offset)
        start = strtab[4] + name
        sizes[elf[start : elf.index(b"\0", start)].decode()] = size
    return sizes


if __name__ == "__main__":
    sys.exit(main())
