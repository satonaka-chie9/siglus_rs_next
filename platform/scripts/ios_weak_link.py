#!/usr/bin/env python3
"""Make non-essential dylib loads weak in an iOS Mach-O binary.

Why this exists
---------------
Apple's ld64 automatically turns a framework load into a *weak* load when the
framework is newer than the app's deployment target, and the SDK `.tbd` files
use `$ld$previous$` directives to point a symbol back at the older framework
that actually shipped it. The Mach-O porter in lld (`ld64.lld`, the linker that
ships inside xtool's Darwin SDK and that we link with on Linux) implements
neither, so `xtool dev build` produces a binary with hard `LC_LOAD_DYLIB`
entries for frameworks that do not exist on older iOS releases. The visible
symptom on an iPhone 8 (iOS 16.7) was, before any of our code ran:

    Library not loaded: /System/Library/Frameworks/SwiftUICore.framework/SwiftUICore
    Reason: tried: ... (no such file)

What it does
------------
Flips `LC_LOAD_DYLIB` (0x0000000c) to `LC_LOAD_WEAK_DYLIB` (0x80000018) for the
libraries in KNOWN_OPTIONAL (plus anything named by `--also-weak`). A weak load
behaves like a normal one when the library is present, and dyld skips it when it
is missing, which is what Apple's linker would have done. The report also shows
how many chained-fixup imports each load owns, which is what you look at when
deciding whether a new library belongs in KNOWN_OPTIONAL; `--all-zero-binds`
sweeps every load that owns no imports.

Weak loads only get you as far as dyld's *library* pass. A binary that survives
that can still die one step later with "Symbol not found" (launchd termination
domain dyld, code 4), because lld also skips ld64's automatic weak *symbol*
binding for API that is newer than the deployment target. `--weak-symbols` sets
the `weak_import` bit of the named chained imports, and `--all-imports-weak`
sets it for all of them: dyld then binds a missing symbol to NULL instead of
aborting at launch, which is what a `if #available` guard in Swift expects.

Both edits are in place: the load command rewrite is 4 bytes of the `cmd` field,
and an import entry rewrite is one bit of an existing field, so command sizes,
file offsets and dylib ordinals stay identical. They must therefore happen
**before** code signing, because the signature covers the Mach-O.

Without `--apply` the tool only reports.
"""

import argparse
import fnmatch
import struct
import sys
import zlib

MH_MAGIC_64 = 0xFEEDFACF
FAT_MAGIC = 0xCAFEBABE
LC_LOAD_DYLIB = 0x0000000C
LC_LOAD_WEAK_DYLIB = 0x80000018
LC_LOAD_UPWARD_DYLIB = 0x80000026
LC_DYLD_CHAINED_FIXUPS = 0x80000034

DYLIB_CMDS = (LC_LOAD_DYLIB, LC_LOAD_WEAK_DYLIB, LC_LOAD_UPWARD_DYLIB)

# Needed for the app to be interesting at all, and present on every iOS release
# that can run a SwiftUI app, so they are never weakened even if --all-zero-binds
# asks for a wide sweep: a missing libswiftCore is a fatal error, not something
# to paper over.
CORE_STRONG = (
    "/usr/lib/libSystem.B.dylib",
    "/usr/lib/libobjc.A.dylib",
    "/usr/lib/libc++.1.dylib",
    "/usr/lib/swift/libswiftCore.dylib",
    "/usr/lib/swift/libswiftSwiftOnoneSupport.dylib",
    "/usr/lib/swift/libswiftDarwin.dylib",
    "/usr/lib/swift/libswiftFoundation.dylib",
    "/usr/lib/swift/libswiftDispatch.dylib",
    "/usr/lib/swift/libswiftObjectiveC.dylib",
    "/usr/lib/swift/libswiftCoreGraphics.dylib",
    "/usr/lib/swift/libswiftQuartzCore.dylib",
    "/usr/lib/swift/libswiftUIKit.dylib",
    "/usr/lib/swift/libswiftMetal.dylib",
    "/System/Library/Frameworks/CoreFoundation.framework/CoreFoundation",
    "/System/Library/Frameworks/Foundation.framework/Foundation",
    "/System/Library/Frameworks/UIKit.framework/UIKit",
    "/System/Library/Frameworks/CoreGraphics.framework/CoreGraphics",
    "/System/Library/Frameworks/QuartzCore.framework/QuartzCore",
    "/System/Library/Frameworks/Metal.framework/Metal",
    "/System/Library/Frameworks/SwiftUI.framework/SwiftUI",
)

# Newer than the deployment target we care about, pulled in only by the SDK's
# autolinking, and absent from the iOS releases this launcher still runs on.
KNOWN_OPTIONAL = (
    "SwiftUICore",  # split out of SwiftUI in iOS 17
)


class MachO:
    """Minimal 64-bit Mach-O reader (fat binaries are handled slice by slice)."""

    def __init__(self, data: bytearray):
        self.data = data
        self.slices = self._fat_slices() or [(0, len(data))]

    def _fat_slices(self):
        if len(self.data) < 8:
            return None
        if struct.unpack_from(">I", self.data, 0)[0] != FAT_MAGIC:
            return None
        nfat = struct.unpack_from(">I", self.data, 4)[0]
        out = []
        for i in range(nfat):
            # fat_arch: cputype, cpusubtype, offset, size, align
            _cpu, _sub, offset, size, _align = struct.unpack_from(">5I", self.data, 8 + i * 20)
            out.append((offset, size))
        return out

    def headers(self):
        for start, _size in self.slices:
            if start + 32 > len(self.data):
                continue
            magic, _cpu, _sub, _type, ncmds, _sizes, _flags, _rsvd = struct.unpack_from(
                "<8I", self.data, start
            )
            if magic != MH_MAGIC_64:
                continue
            yield start, ncmds, start + 32

    def load_commands(self):
        """[(slice_start, file_offset, cmd, cmdsize, install_name_or_None), ...]"""
        out = []
        for start, ncmds, pos in self.headers():
            for _ in range(ncmds):
                cmd, cmdsize = struct.unpack_from("<II", self.data, pos)
                name = None
                if cmd in DYLIB_CMDS:
                    name_off = struct.unpack_from("<I", self.data, pos + 8)[0]
                    end = self.data.index(b"\0", pos + name_off)
                    name = self.data[pos + name_off : end].decode()
                out.append((start, pos, cmd, cmdsize, name))
                pos += cmdsize
        return out

    def imports(self):
        """Every chained-fixup import: {ordinal, name, weak, flags_at, shift}.

        Offsets in `dyld_chained_fixups_header` are relative to the header, which
        itself sits at the `dataoff` of the LC_DYLD_CHAINED_FIXUPS
        linkedit_data_command. Entry layouts come from <mach-o/dyld_chain_fixups.h>:

          format 1 dyld_chained_import          4 bytes, lib ordinal 8 bits
          format 2 dyld_chained_import_addend   8 bytes, lib ordinal 8 bits
          format 3 dyld_chained_import_addend64 16 bytes, lib ordinal 16 bits

        In all three the `weak_import` bit is the bit right above the ordinal. The
        ordinal is a signed value: 1..N index the LC_LOAD_* commands (dyld binds
        the symbol in that one library), while 0xFE/0xFD are the flat and weak-flat
        lookups and 0xFF is the main executable.
        """
        out = []
        for _start, pos, cmd, _size, _name in self.load_commands():
            if cmd != LC_DYLD_CHAINED_FIXUPS:
                continue
            dataoff, datasize = struct.unpack_from("<II", self.data, pos + 8)
            (
                _version,
                _starts_off,
                imports_off,
                symbols_off,
                imports_count,
                imports_format,
                symbols_format,
            ) = struct.unpack_from("<7I", self.data, dataoff)
            layout = {
                # dyld_chained_import: one word, lib_ordinal:8, weak_import:1,
                # name_offset:23 -- so the table size is imports_count * 4.
                1: (4, "<I", 8, None),
                # dyld_chained_import_addend / _addend64 keep the name offset in
                # a separate word. lld only ever emits format 1, so these two are
                # unverified here.
                2: (12, "<I", 8, 8),
                3: (16, "<Q", 16, 8),
            }.get(imports_format)
            if layout is None:
                print(
                    f"warning: unsupported imports_format {imports_format}, "
                    "imports unavailable",
                    file=sys.stderr,
                )
                continue
            entry, unpack, ordinal_bits, name_at = layout
            weak_bit = ordinal_bits
            names = self._import_names(dataoff, datasize, symbols_off, symbols_format)
            base = dataoff + imports_off
            for index in range(imports_count):
                at = base + index * entry
                word = struct.unpack_from(unpack, self.data, at)[0]
                ordinal = word & ((1 << ordinal_bits) - 1)
                if name_at is None:
                    name_off = word >> (weak_bit + 1)
                else:
                    name_off = struct.unpack_from("<I", self.data, at + name_at)[0]
                out.append(
                    {
                        "ordinal": ordinal,
                        "name": names.get(name_off, ""),
                        "weak": bool(word >> weak_bit & 1),
                        "flags_at": at,
                        "weak_bit": weak_bit,
                    }
                )
        return out

    def _import_names(self, header_at, datasize, symbols_off, symbols_format):
        """Byte offset -> symbol name, for the imports string table."""
        blob = bytes(self.data[header_at + symbols_off : header_at + datasize])
        if symbols_format == 1:
            try:
                blob = zlib.decompress(blob)
            except zlib.error:
                print("warning: cannot inflate the imports string table", file=sys.stderr)
                return {}
        names = {}
        start = 0
        for i, byte in enumerate(blob):
            if byte == 0:
                names[start] = blob[start:i].decode(errors="replace")
                start = i + 1
        return names

    def import_counts(self):
        """Chained-fixup import count per dylib ordinal (1 = first LC_LOAD_*)."""
        counts = {}
        for entry in self.imports():
            if 0 < entry["ordinal"] <= self.dylib_count():
                counts[entry["ordinal"]] = counts.get(entry["ordinal"], 0) + 1
        return counts

    def dylib_count(self):
        return len([row for row in self.load_commands() if row[2] in DYLIB_CMDS])


def plan(data, keep_extra, weak_extra, aggressive, weak_symbols, weak_libs, all_imports_weak):
    """Return (macho, per-library rows, per-import weak decisions)."""
    macho = MachO(data)
    loads = [row for row in macho.load_commands() if row[2] in DYLIB_CMDS]
    if not loads:
        raise SystemExit("no LC_LOAD_DYLIB found: is this a 64-bit Mach-O executable?")
    counts = macho.import_counts()
    rows = []
    for ordinal, (_start, pos, cmd, _size, name) in enumerate(loads, start=1):
        base = name.rsplit("/", 1)[-1]
        imports = counts.get(ordinal, 0)
        weaken = base in KNOWN_OPTIONAL or base in weak_extra
        # Wide sweep: every load the binary does not appear to bind anything to.
        if aggressive and imports == 0 and name not in CORE_STRONG:
            weaken = True
        if base in keep_extra:
            weaken = False
        rows.append(
            {
                "ordinal": ordinal,
                "name": name,
                "base": base,
                "cmd": cmd,
                "pos": pos,
                "imports": imports,
                "weaken": weaken,
            }
        )

    lib_by_ordinal = {row["ordinal"]: row["base"] for row in rows}
    # A weak load is only half of what Apple's linker does: ld64 also turns the
    # symbol references into weak ones, because dyld aborts on a strong reference
    # into a library it skipped. Without this, weakening SwiftUICore just moves the
    # launch failure from "Library missing" to "Symbol not found".
    weak_libs_by_ordinal = {
        row["ordinal"]: row["base"] for row in rows if row["cmd"] == LC_LOAD_WEAK_DYLIB or row["weaken"]
    }
    n_dylibs = len(rows)
    symbol_rows = []
    for entry in macho.imports():
        if 0 < entry["ordinal"] <= n_dylibs:
            lib = lib_by_ordinal[entry["ordinal"]]
        elif entry["ordinal"] == 0xFF:
            lib = "<self>"
        elif entry["ordinal"] in (0xFE, 0x7E):
            lib = "<flat>"
        elif entry["ordinal"] in (0xFD, 0x7D):
            lib = "<weak-flat>"
        else:
            lib = "<ordinal-%d>" % entry["ordinal"]
        want = all_imports_weak or entry["ordinal"] in weak_libs_by_ordinal
        want = want or any(fnmatch.fnmatch(entry["name"], pat) for pat in weak_symbols)
        want = want or any(fnmatch.fnmatch(lib, pat) for pat in weak_libs)
        symbol_rows.append({**entry, "lib": lib, "weaknow": entry["weak"], "want": want})
    return macho, rows, symbol_rows


def main():
    ap = argparse.ArgumentParser(description="Flip non-essential dylib loads to weak.")
    ap.add_argument("binary", help="app executable inside Payload/*.app")
    ap.add_argument("--apply", action="store_true", help="rewrite the file (default: report only)")
    ap.add_argument(
        "--keep-strong",
        action="append",
        default=[],
        metavar="NAME",
        help="library basename that must stay a strong load (repeatable)",
    )
    ap.add_argument(
        "--also-weak",
        action="append",
        default=[],
        metavar="NAME",
        help="library basename to weaken in addition to KNOWN_OPTIONAL (repeatable)",
    )
    ap.add_argument(
        "--all-zero-binds",
        action="store_true",
        help="also weaken every load that no chained import is attributed to",
    )
    ap.add_argument(
        "--weak-symbols",
        action="append",
        default=[],
        metavar="PATTERN",
        help="glob over imported symbol names to mark as weak imports (repeatable)",
    )
    ap.add_argument(
        "--weak-lib",
        action="append",
        default=[],
        metavar="PATTERN",
        help="glob over library basenames whose imports should all be weak (repeatable)",
    )
    ap.add_argument(
        "--all-imports-weak",
        action="store_true",
        help="mark every chained import weak: dyld binds a missing symbol to NULL "
        "instead of aborting at launch, which is what an `if #available` guard needs",
    )
    ap.add_argument(
        "--list-imports",
        action="store_true",
        help="print the symbol -> library table instead of the load command table",
    )
    ap.add_argument("--quiet", action="store_true", help="only print the summary line")
    args = ap.parse_args()

    with open(args.binary, "rb") as handle:
        data = bytearray(handle.read())
    _macho, rows, symbol_rows = plan(
        data,
        args.keep_strong,
        args.also_weak,
        args.all_zero_binds,
        args.weak_symbols,
        args.weak_lib,
        args.all_imports_weak,
    )

    if args.list_imports:
        for entry in symbol_rows:
            flag = "weak" if (entry["weaknow"] or entry["want"]) else "str "
            print(f"{flag}  {entry['lib']:<28} {entry['name']}")

    if not args.quiet and not args.list_imports:
        print(f"{'ord':>3} {'binds':>6}  {'now':<9} {'plan':<6} name")
        for row in rows:
            now = {
                LC_LOAD_DYLIB: "strong",
                LC_LOAD_WEAK_DYLIB: "weak",
                LC_LOAD_UPWARD_DYLIB: "upward",
            }[row["cmd"]]
            if row["cmd"] == LC_LOAD_WEAK_DYLIB:
                nxt = "ok"
            else:
                nxt = "weak" if row["weaken"] else "keep"
            print(f"{row['ordinal']:>3} {row['imports']:>6}  {now:<9} {nxt:<6} {row['name']}")

    todo = [r for r in rows if r["weaken"] and r["cmd"] == LC_LOAD_DYLIB]
    symbol_todo = [e for e in symbol_rows if e["want"] and not e["weaknow"]]
    if args.apply:
        for row in todo:
            struct.pack_into("<I", data, row["pos"], LC_LOAD_WEAK_DYLIB)
        for entry in symbol_todo:
            word = struct.unpack_from("<I", data, entry["flags_at"])[0]
            struct.pack_into("<I", data, entry["flags_at"], word | (1 << entry["weak_bit"]))
        with open(args.binary, "wb") as handle:
            handle.write(data)
    label = "weakened" if args.apply else "would weaken"
    risky = [r["base"] for r in todo if r["imports"]]
    print(
        f"{label} {len(todo)} of {len(rows)} load command(s)"
        + (f"; these keep real bindings after weakening: {', '.join(risky)}" if risky else "")
    )
    print(
        f"{label} {len(symbol_todo)} of {len(symbol_rows)} import(s)"
        f" ({len([e for e in symbol_rows if e['weaknow'] or e['want']])} weak afterwards)"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
