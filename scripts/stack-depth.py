#!/usr/bin/env python3
"""The deepest the firmware's main stack can go, read from its image.

The stack region is whatever RAM the statics leave, and a stack that outgrows
it panics mid-story or, at boot, bricks the box until J100 is shorted. This
bounds the worst case without the box.

**Decoding.** Only code that control can reach is decoded, from each function
symbol along fall-through, branches, jumps, calls and switch tables. A linear
sweep would also decode the literal pools and other data among the code, and
lose step with the real instructions after them. objdump decodes; each round
hands it the code to decode as one raw binary, every piece at its real
address modulo 4 and after `nop.n` padding that brings the decoder back in
step, so relative targets map back exactly. Literal values are read from the
ELF.

**Frames.** Every Xtensa windowed function starts with `entry a1, N`, which
reserves its frame. Constant adjustments (`addi`/`addmi a1, a1, -N`) count
too. Growth by an amount known only at run time (`movsp a1`, as a C
variable-length array compiles) needs a stated bound.

**Calls.** `callN target` names its callee. Which function `callxN aR` calls
comes from a data flow over its function: every register holds the set of
function addresses `l32r` may have loaded into it on the way, or is unknown,
and so do the frame slots it was spilled to.

**Nothing is guessed.** An indirect call, run-time growth or recursion on a
path from a root, which the image alone does not bound, must be resolved in
the resolutions file, with its reason. Anything left unresolved fails the run
and is listed.

Usage: stack-depth.py [--remarks DIR] IMAGE ROM RESOLUTIONS...
       stack-depth.py --self-test

ROM is Espressif's ELF of the chip's mask ROM: the image calls its routines,
which are decoded like the image's own. DIR holds the build's
`stack-frame-layout` remarks (scripts/rustc-remarks.sh writes them), which
tell which frame slots hold a function's spilled registers.

`XTENSA_OBJDUMP` and `XTENSA_NM` name the toolchain's tools (default
`xtensa-esp32s3-elf-objdump`, `xtensa-esp32s3-elf-nm`).
"""

import bisect
import os
import re
import struct
import subprocess
import sys
import tempfile
import tomllib
from dataclasses import dataclass, field

# --- Instructions -------------------------------------------------------------

BRANCH = re.compile(r"^(b[\w.]*|loop[\w.]*)$")
ENDS_BLOCK = re.compile(
    r"^(j|jx|ret[\w.]*|rfe|rfi|rfwo|rfwu|rfde|rfdd|rfdo|ill[\w.]*|break\.n|break)$"
)
CALL = re.compile(r"^call(0|4|8|12)$")
CALLX = re.compile(r"^callx(0|4|8|12)$")
# Instructions whose first operand is read, not written: stores, branches,
# shift-amount setters, special-register writes, calls, jumps and returns.
READS_FIRST = re.compile(
    r"^(s8i|s16i|s32i|s32i\.n|s32e|s32c1i|s32nb|b[\w.]*|wsr\.[\w.]+|wur\.[\w.]+|wer"
    r"|ssl|ssr|ssa8b|ssa8l|ssai|call[\w.]*|j|jx|ret[\w.]*|loop[\w.]*|isync|rsync|esync|dsync"
    r"|memw|extw|excw|nop[\w.]*|break[\w.]*|ill[\w.]*|syscall|waiti|rf[\w.]+|wdtlb|witlb|idtlb|iitlb"
    r"|dhi|dhu|dhwb[\w.]*|dii|diu|diwb[\w.]*|dpfr[\w.]*|dpfw[\w.]*|ihi|ihu|iii|iiu|ipf[\w.]*|ldct|sdct|lict|sict"
    r"|wfr|wptlb|ee\.st[\w.]*|ee\.vst[\w.]*|ssx[\w.]*|ssi[\w.]*|ssip|ssxp)$"
)


@dataclass(frozen=True)
class Instruction:
    address: int
    size: int
    op: str
    operands: tuple
    # Where a branch, jump or call goes.
    target: int | None = None
    # For `l32r`, the word it loads.
    literal: int | None = None


@dataclass
class Function:
    name: str
    address: int
    frame: int = 0
    # Constant adjustments of the stack pointer after `entry`.
    adjust: int = 0
    # Whether the stack pointer moves by an amount known only at run time.
    dynamic: bool = False
    calls: set = field(default_factory=set)
    # Indirect calls the data flow does not resolve, by instruction address.
    unresolved: list = field(default_factory=list)
    # Every name at its address: the compiler merges identical functions,
    # and keeps the names of all.
    aliases: tuple = ()
    # Compiled from Rust, whose references reach only their own object.
    rust: bool = False

    def search(self, pattern) -> bool:
        return any(pattern.search(n) for n in self.aliases or (self.name,))

    def fullmatch(self, pattern) -> bool:
        return any(pattern.fullmatch(n) for n in self.aliases or (self.name,))

    # The compiler's spill slots, which no pointer reaches: (offset from
    # the stack pointer the function was called with, size).
    spills: list = field(default_factory=list)
    # The words its `l32r`s load, function addresses among them.
    literals: set = field(default_factory=set)
    # Where control in it reaches bytes that decode as no instruction.
    undecoded: set = field(default_factory=set)


STACK_POINTER = ("a1", "sp")


def immediate(text: str) -> int:
    """An immediate operand: objdump prints negative ones of 256 and more
    as 32-bit hex, `addmi a1, a1, -256` as `0xffffff00`."""
    value = int(text, 0)
    return value - (1 << 32) if value >= 1 << 31 else value


# Loads and stores, whose second operand is their base address.
ACCESS = re.compile(r"^(l8ui|l16ui|l16si|l32i|l32i\.n|s8i|s16i|s32i|s32i\.n)$")


def lowest_escape(instructions: dict) -> int | None:
    """The lowest offset into its frame whose address the function lets out
    of the stack pointer, from where on a callee, or a store through any
    pointer, may write it. `None` if it lets out none."""
    lowest = None
    for i in instructions.values():
        operands = i.operands
        if not any(o in STACK_POINTER for o in operands):
            continue
        if i.op == "entry" or (ACCESS.match(i.op) and operands[0] not in STACK_POINTER):
            continue
        if (
            i.op in ("addi", "addmi")
            and operands[0] in STACK_POINTER
            and operands[1] in STACK_POINTER
        ):
            continue
        if i.op == "movsp" and operands[0] in STACK_POINTER:
            continue
        # `or a1, a1, a1`, which GCC emits as a no-op.
        if i.op == "or" and all(o in STACK_POINTER for o in operands):
            continue
        if i.op in ("addi", "addi.n", "addmi") and operands[1] in STACK_POINTER:
            offset = immediate(operands[2])
        else:
            offset = 0
        lowest = offset if lowest is None else min(lowest, offset)
    return lowest


# How many values a register may hold before it counts as unknown, so that
# a pointer stepping through a loop ends the data flow.
MOST_VALUES = 64
WINDOWED = re.compile(r"^callx?(4|8|12)$")


def transfer(i: Instruction, state: dict, private, constant, tables: dict) -> dict:
    """What each register and frame slot may hold after `i`. Frame slots at
    offsets `private` rejects may be written by callees and through
    pointers. `tables` are the function's switch tables, by address."""
    state = dict(state)
    op, operands = i.op, i.operands

    def values(reg, step=0):
        held = state.get(reg)
        if held is None:
            return None
        return frozenset((v + step) & 0xFFFFFFFF for v in held)

    below = None
    if op == "sub" and operands[1] in STACK_POINTER and operands[0] not in STACK_POINTER:
        below = values(operands[2])
    # `addx4 aD, aIndex, aTable` points into a switch table the function has.
    indexed = None
    if op == "addx4" and (bases := values(operands[2])) is not None and bases <= tables.keys():
        indexed = bases

    if op == "l32r":
        state[operands[0]] = frozenset({i.literal}) if i.literal is not None else None
    elif op in ("mov", "mov.n") or (op == "or" and operands[1] == operands[2]):
        state[operands[0]] = values(operands[1])
    elif op in ("addi", "addi.n", "addmi") and operands[0] not in STACK_POINTER:
        state[operands[0]] = (
            values(operands[1], immediate(operands[2]))
            if operands[1] not in STACK_POINTER
            else None
        )
    elif op in ("s32i", "s32i.n") and operands[1] in STACK_POINTER:
        # A spill to the frame keeps what the register held.
        state[f"[{immediate(operands[2])}]"] = state.get(operands[0])
    elif op in ("s8i", "s16i") and operands[1] in STACK_POINTER:
        state.pop(f"[{immediate(operands[2]) & ~3}]", None)
    elif op in ("l32i", "l32i.n") and operands[1] in STACK_POINTER:
        state[operands[0]] = state.get(f"[{immediate(operands[2])}]")
    elif (
        op in ("l32i", "l32i.n")
        and immediate(operands[2]) == 0
        and (indexed := state.get("table-" + operands[1]))
    ):
        # An entry of a switch table, at an index the data flow does not know.
        state[operands[0]] = frozenset(word for table in indexed for word in tables[table])
    elif op in ("l32i", "l32i.n"):
        # A word read from memory nothing writes, such as a vtable in flash.
        words = None
        if (bases := values(operands[1], immediate(operands[2]))) is not None:
            words = frozenset(constant(a) for a in bases)
            if None in words:
                words = None
        state[operands[0]] = words
    else:
        if op.startswith(("s8i", "s16i", "s32", "call", "ee.")):
            # A callee, or a store through a pointer, may write the frame.
            state = {
                r: v for r, v in state.items() if not r.startswith("[") or private(int(r[1:-1]))
            }
        if operands and operands[0] and not READS_FIRST.match(op):
            state[operands[0]] = None
        if op.startswith("ee."):
            # Vector loads and stores step their address register too.
            for reg in operands:
                state.pop(reg, None)
    # How far below the stack pointer a register points, for a frame too
    # large for `entry`, which `sub` and `movsp` then reserve.
    if operands and operands[0] and not READS_FIRST.match(op):
        state.pop("sp-" + operands[0], None)
        state.pop("table-" + operands[0], None)
    if below is not None:
        state["sp-" + operands[0]] = below
    if indexed is not None:
        state["table-" + operands[0]] = indexed
    if operands and operands[0] in STACK_POINTER and op in ("movsp", "addi", "addmi"):
        # The frame moved: its slots are at other offsets now.
        state = {r: v for r, v in state.items() if not r.startswith("[")}
    if m := WINDOWED.match(op):
        # The callee's registers, the return value among them.
        for n in range(int(m.group(1)), 16):
            for key in (f"a{n}", f"sp-a{n}", f"table-a{n}"):
                state.pop(key, None)
    elif op in ("call0", "callx0"):
        for n in [0] + list(range(2, 12)):
            for key in (f"a{n}", f"sp-a{n}", f"table-a{n}"):
                state.pop(key, None)
    for reg, held in state.items():
        if held is not None and len(held) > MOST_VALUES:
            state[reg] = None
    return state


def analyse(
    f: Function, instructions: dict, successors: dict, constant=lambda address: None, tables=None
) -> None:
    """Reads one function's frame, calls and stack adjustments from its
    instructions, by address, and the successors of each inside it.
    `constant` gives the word at an address nothing writes to, if any;
    `tables` are its switch tables, by address."""
    start = f.address
    if start in instructions and instructions[start].op == "entry":
        f.frame = immediate(instructions[start].operands[1])
    # Spill slots outlive calls and stores unless others can reach them. A
    # Rust reference reaches only its own object, which starts where it
    # points: the frame below the lowest address let out stays the
    # function's. C may step back from a member to its struct, so there
    # the whole frame is exposed. Spill slots are the compiler's own.
    exposed = lowest_escape(instructions)
    if exposed is not None and not f.rust:
        exposed = 0
    spilled = [(f.frame + offset, f.frame + offset + size) for offset, size in f.spills]

    def private(slot):
        return (
            exposed is None
            or slot + 4 <= exposed
            or any(low <= slot and slot + 4 <= high for low, high in spilled)
        )

    # The data flow: what each register, and each frame slot, may hold.
    UNKNOWN = None
    state_in = {a: UNKNOWN for a in instructions}
    state_in[start] = {}
    work = [start]
    while work:
        address = work.pop()
        i = instructions[address]
        state = transfer(i, state_in[address], private, constant, tables or {})
        nexts = successors[address]
        if (
            i.op == "jx"
            and (known := state_in[address].get(i.operands[0]))
            and known <= instructions.keys()
        ):
            # A jump to an address the data flow knows goes there alone.
            nexts = sorted(known)
        for s in nexts:
            if state_in[s] is UNKNOWN:
                merged = state
            else:
                merged = {}
                for reg in state_in[s].keys() & state.keys():
                    a, b = state_in[s][reg], state[reg]
                    merged[reg] = None if a is None or b is None else a | b
            if merged != state_in[s]:
                state_in[s] = merged
                work.append(s)

    for address, i in instructions.items():
        state = state_in[address] or {}
        operands = i.operands
        if i.op == "l32r" and i.literal is not None:
            f.literals.add(i.literal)
        if CALL.match(i.op):
            if i.target is not None:
                f.calls.add(i.target)
        elif CALLX.match(i.op):
            if targets := state.get(operands[0]):
                f.calls |= targets
            else:
                f.unresolved.append(address)
        elif i.op == "movsp" and operands[0] in STACK_POINTER:
            if (below := state.get("sp-" + operands[1])) is not None:
                f.adjust += max(below)
            else:
                f.dynamic = True
        elif i.op in ("addi", "addmi") and operands[:2] in (("a1", "a1"), ("sp", "sp")):
            step = immediate(operands[2])
            if step < 0:
                f.adjust -= step


# --- The bound ------------------------------------------------------------------


class Unbounded(Exception):
    """What keeps a root from having a bound."""


@dataclass
class Resolutions:
    # (caller pattern, [target patterns], closure pattern or None, table
    # pattern or None, loader pattern or None)
    indirect: list = field(default_factory=list)
    # (entry pattern, bytes): all run-time growth below a matching function
    growth: list = field(default_factory=list)
    # (pattern, depth): how many of the matching functions, which call each
    # other, are active at once at most
    recursion: list = field(default_factory=list)
    # (symbol, symbol): a word in RAM that holds the second one's address
    cells: list = field(default_factory=list)
    # (caller pattern, callee pattern): calls that, from a root, run on
    # another task's stack
    elsewhere: list = field(default_factory=list)
    roots: list = field(default_factory=list)
    # Functions that end the run, whose depth is not counted
    ends: list = field(default_factory=list)

    @staticmethod
    def load(paths: list) -> "Resolutions":
        r = Resolutions()
        for path in paths:
            with open(path, "rb") as f:
                data = tomllib.load(f)
            r.indirect += [
                (
                    re.compile(i["caller"]),
                    [re.compile(t) for t in i.get("targets", [])],
                    re.compile(i["closures"]) if "closures" in i else None,
                    re.compile(i["tables"]) if "tables" in i else None,
                    re.compile(i["loaded_by"]) if "loaded_by" in i else None,
                )
                for i in data.get("indirect", [])
            ]
            r.growth += [(re.compile(g["entry"]), g["bytes"]) for g in data.get("growth", [])]
            r.recursion += [
                (re.compile(c["functions"]), c["depth"]) for c in data.get("recursion", [])
            ]
            r.cells += [(c["symbol"], c["holds"]) for c in data.get("cells", [])]
            r.elsewhere += [
                (re.compile(e["caller"]), re.compile(e["callee"]))
                for e in data.get("elsewhere", [])
            ]
            r.roots += data.get("roots", [])
            r.ends += [re.compile(e["functions"]) for e in data.get("ends", [])]
        return r


# The `call_once` of a closure made into a trait object.
SHIM = re.compile(r"^<(.+) as core::ops::function::FnOnce<.*>>::call_once::\{shim:vtable#\d+\}$")


# A recursion's `depth` for which `formatting_bound` weighs the stack.
FORMATTING_DEPTH = "formatting"

# The implementations `core::fmt` calls through an `Argument`'s function or a
# `&dyn` vtable, and the formatting machinery between them.
FORMATTER = re.compile(
    r" as core::fmt::(Display|Debug|LowerHex|UpperHex|Binary|Octal|LowerExp|UpperExp|Pointer)>::fmt$"
)
MACHINERY = re.compile(r"core::fmt::")


def formatting_bound(functions: dict, ends: set, own) -> int | str:
    """The most stack the formatting functions take at once, in bytes, or
    why there is no such bound.

    Formatting nests when an implementation hands another to the
    machinery: as the function an `Argument` carries, or the `fmt` of a
    `&dyn` vtable it loads, or by calling it. So the deepest nesting is the
    heaviest chain of implementations, each handing over the next from its
    own code, every level costing its implementation's frame (`own`) and the
    machinery's heaviest chain of calls before the next one runs, and the
    machinery once more at the top. A chain that comes back to itself has no
    bound. Code that ends the run (`ends`) is not followed.
    """
    word = getattr(functions, "word", lambda address: None)
    formatters = {a for a, f in functions.items() if f.search(FORMATTER)}
    machinery = {a for a, f in functions.items() if f.search(MACHINERY) and a not in formatters}

    def handed_over(a: int) -> set:
        seen, todo, out = {a}, [a], set()
        while todo:
            f = functions[todo.pop()]
            for w in f.literals:
                if w in formatters and w != a:
                    out.add(w)
                elif w not in functions:
                    # A vtable: `drop_in_place`, size, alignment, then `fmt`.
                    vtable = [word(w + 4 * k) for k in range(4)]
                    if (
                        None not in vtable
                        and (vtable[0] == 0 or vtable[0] in functions)
                        and vtable[1] < 0x10000
                        and vtable[2] in (1, 2, 4, 8, 16)
                        and vtable[3] in formatters
                    ):
                        out.add(vtable[3])
            for callee in f.calls:
                if callee in formatters and callee != a:
                    out.add(callee)
                elif callee in functions and callee not in seen | machinery | ends | formatters:
                    seen.add(callee)
                    todo.append(callee)
        return out

    def heaviest(nodes: set, edges, weight) -> int | str:
        memo, active = {}, set()

        def visit(a):
            if a in memo:
                return memo[a]
            if a in active:
                raise ValueError(functions[a].name)
            active.add(a)
            memo[a] = weight(a) + max((visit(b) for b in edges(a)), default=0)
            active.discard(a)
            return memo[a]

        try:
            return max((visit(a) for a in nodes), default=0)
        except ValueError as e:
            return e.args[0]

    calls = {
        a: [c for c in functions[a].calls if c in machinery and c not in ends] for a in machinery
    }
    between = heaviest(machinery, calls.get, own)
    if isinstance(between, str):
        return f"recursion: the formatting machinery calls itself at {between}"
    handed = {a: handed_over(a) for a in formatters}
    chain = heaviest(formatters, handed.get, lambda a: own(a) + between)
    if isinstance(chain, str):
        return f"recursion: formatting nests through itself at {chain}"
    return between + chain


def cycles(graph: dict, root: int) -> list:
    """The strongly connected components of `graph` reachable from `root`,
    callees before callers (Tarjan's, without recursion)."""
    index, low, on_stack, stack, components = {}, {}, set(), [], []
    work = [(root, iter(graph[root]))]
    index[root] = low[root] = 0
    stack.append(root)
    on_stack.add(root)
    while work:
        node, edges = work[-1]
        for callee in edges:
            if callee not in index:
                index[callee] = low[callee] = len(index)
                stack.append(callee)
                on_stack.add(callee)
                work.append((callee, iter(graph[callee])))
                break
            if callee in on_stack:
                low[node] = min(low[node], index[callee])
        else:
            work.pop()
            if work:
                low[work[-1][0]] = min(low[work[-1][0]], low[node])
            if low[node] == index[node]:
                component = []
                while True:
                    member = stack.pop()
                    on_stack.discard(member)
                    component.append(member)
                    if member == node:
                        break
                components.append(component)
    return components


def deepest(functions: dict, resolutions: Resolutions, root: int):
    """The deepest path from the function at `root`, as (bytes, [function
    names]), or raises `Unbounded` listing everything on reachable paths
    that has no bound."""
    problems = []
    matching = {}

    def ends(f):
        return any(f.fullmatch(e) for e in resolutions.ends)

    def targets_of(patterns, closures, tables, loaders):
        key = (
            tuple(p.pattern for p in patterns),
            closures and closures.pattern,
            tables and tables.pattern,
            loaders and loaders.pattern,
        )
        if key not in matching:
            # Patterns may name functions this image does not link, so a list
            # stays complete; one that names none at all is stale.
            found = {a for a, g in functions.items() if any(g.search(p) for p in patterns)}
            if tables and hasattr(functions, "held_by"):
                found |= functions.held_by(tables)
            if loaders:
                # The functions whose address the matching functions load,
                # such as those that fill a table of pointers in RAM.
                found |= {
                    w
                    for g in functions.values()
                    if g.search(loaders)
                    for w in g.literals
                    if w in functions
                }
            if closures:
                # A closure made into a trait object has a shim for
                # `call_once`, and its body is the vtable's `call_mut` and
                # `call`.
                bodies = set()
                for a, g in functions.items():
                    for alias in g.aliases or (g.name,):
                        if (m := SHIM.match(alias)) and closures.search(m.group(1)):
                            found.add(a)
                            bodies.add(m.group(1))
                found |= {a for a, g in functions.items() if bodies & set(g.aliases or (g.name,))}
            if (patterns or closures or tables or loaders) and not found:
                problems.append(f"no function matches the resolution targets {key}")
            matching[key] = found
        return matching[key]

    # The call graph from `root`, with resolved indirect calls.
    graph = {}
    pending = [root]
    while pending:
        address = pending.pop()
        if address in graph:
            continue
        f = functions.get(address)
        edges = set()
        if f is None:
            problems.append(f"call into {address:#x}, which the image has no code for")
        elif f.undecoded:
            problems.append(
                f"control in {f.name} reaches bytes that decode as no instruction, at "
                + ", ".join(hex(a) for a in sorted(f.undecoded))
            )
        elif not ends(f):
            # A call into address 0, through a null pointer, faults into the
            # panic handler, which ends the run like any panic.
            edges = set(f.calls) - {0}
            if f.unresolved:
                matched = [rest for caller, *rest in resolutions.indirect if f.search(caller)]
                if not matched:
                    problems.append(
                        f"indirect call in {f.name} at {', '.join(hex(a) for a in sorted(f.unresolved))}"
                    )
                for patterns, closures, tables, loaders in matched:
                    edges |= targets_of(patterns, closures, tables, loaders)
            for caller, callee in resolutions.elsewhere:
                if f.fullmatch(caller):
                    edges = {
                        c for c in edges if not (c in functions and functions[c].fullmatch(callee))
                    }
        graph[address] = sorted(edges)
        pending += edges

    def name(address):
        return functions[address].name if address in functions else f"{address:#x}"

    def own(address):
        f = functions.get(address)
        return 0 if f is None or ends(f) else f.frame + f.adjust

    # A cycle counts as many frames of its largest as may be active at once,
    # or, for formatting, what `formatting_bound` weighs.
    component_of, times, weighed = {}, {}, {}
    for n, component in enumerate(cycles(graph, root)):
        for address in component:
            component_of[address] = n
        if len(component) > 1 or component[0] in graph[component[0]]:
            depths = [
                depth
                for pattern, depth in resolutions.recursion
                if all(a in functions and functions[a].fullmatch(pattern) for a in component)
            ]
            if FORMATTING_DEPTH in depths:
                derived = formatting_bound(
                    functions, {a for a, f in functions.items() if ends(f)}, own
                )
                if isinstance(derived, str):
                    problems.append(derived)
                else:
                    weighed[n] = derived
                depths = [d for d in depths if d != FORMATTING_DEPTH] or [1]
            if not depths:
                problems.append("recursion: " + " -> ".join(sorted(name(a) for a in component)))
            times[n] = min(depths, default=1)
        else:
            times[n] = 1
    members = {}
    for address, n in component_of.items():
        members.setdefault(n, []).append(address)

    memo = {}

    def visit(n: int, inside: bool):
        """The deepest path from component `n`, `inside` an entry whose
        growth is bounded."""
        if (n, inside) in memo:
            return memo[(n, inside)]
        component = members[n]
        extra = 0
        if not inside:
            bounds = [
                b
                for a in component
                if a in functions
                for pattern, b in resolutions.growth
                if functions[a].fullmatch(pattern)
            ]
            if bounds:
                extra, inside = max(bounds), True
        if not inside:
            for a in component:
                if a in functions and functions[a].dynamic and not ends(functions[a]):
                    problems.append(f"run-time stack growth in {name(a)}")
        largest = max(component, key=own)
        best = (0, [])
        for a in component:
            for callee in graph[a]:
                if component_of[callee] != n:
                    depth = visit(component_of[callee], inside)
                    if depth[0] > best[0]:
                        best = depth
        label = name(largest) if times[n] == 1 else f"{name(largest)} ×{times[n]}"
        if n in weighed:
            label = f"formatting, nested as deep as the image allows ({name(largest)} largest)"
        if extra:
            label += f", {extra} bytes at run time below it"
        cost = weighed.get(n, times[n] * own(largest)) + extra
        memo[(n, inside)] = (cost + best[0], [(cost, label)] + best[1])
        return memo[(n, inside)]

    result = visit(component_of[root], False)
    if problems:
        raise Unbounded(sorted(set(problems)))
    return result


def named(functions: dict, pattern: str) -> list:
    """The addresses of the functions whose name matches `pattern` whole."""
    return [a for a, f in functions.items() if f.fullmatch(re.compile(pattern))]


# --- The image ------------------------------------------------------------------


# The chip's mask ROM: instruction ROM and data ROM. The ROM's own RAM
# sections are left out, as the firmware's statics take that RAM.
ROM = range(0x3FF00000, 0x40060000)


class Elf:
    """The contents of 32-bit little-endian ELFs, by address: the image's
    sections and the ROM's."""

    def __init__(self, image: str, rom: str):
        self.sections = []  # (address, size, data, executable, written)
        for path, keep in ((image, None), (rom, ROM)):
            with open(path, "rb") as f:
                data = f.read()
            (shoff,) = struct.unpack_from("<I", data, 0x20)
            shentsize, shnum = struct.unpack_from("<HH", data, 0x2E)
            for n in range(shnum):
                _, kind, flags, addr, offset, size = struct.unpack_from(
                    "<IIIIII", data, shoff + n * shentsize
                )
                # SHT_PROGBITS at an address. Nothing writes the mask ROM,
                # whatever its sections say.
                if kind == 1 and addr and size and (keep is None or addr in keep):
                    written = bool(flags & 1) and keep is None
                    self.sections.append(
                        (addr, size, data[offset : offset + size], bool(flags & 4), written)
                    )
        self.sections.sort()
        self.starts = [s[0] for s in self.sections]

    def section(self, address: int):
        k = bisect.bisect_right(self.starts, address) - 1
        if k >= 0 and address < self.starts[k] + self.sections[k][1]:
            return self.sections[k]
        return None

    def is_code(self, address: int) -> bool:
        s = self.section(address)
        return bool(s and s[3])

    def read(self, address: int, length: int) -> bytes | None:
        s = self.section(address)
        if not s or address + length > s[0] + s[1]:
            return None
        return s[2][address - s[0] : address - s[0] + length]

    def word(self, address: int) -> int | None:
        b = self.read(address, 4)
        return struct.unpack("<I", b)[0] if b else None

    def constant(self, address: int) -> int | None:
        """The word at `address`, if nothing writes it at run time."""
        s = self.section(address)
        return self.word(address) if s and not s[4] and address % 4 == 0 else None


# Two-byte `nop.n`s: wherever a decoder stood in them, it is in step after one
# instruction.
PADDING = b"\x3d\xf0" * 8
# Whole instructions that take a blob from one address modulo 4 to another.
FILLER = {0: b"", 1: b"\xf0\x20\x00\x3d\xf0", 2: b"\x3d\xf0", 3: b"\xf0\x20\x00"}
# How far one round decodes from each place before it is asked again.
WINDOW = 1024
LINE = re.compile(r"^\s*([0-9a-f]+):\t([0-9a-f]+)\s+\t(\S+)\t?(.*)$")


def decode_round(elf: Elf, starts: list) -> dict:
    """Decodes from each of `starts`, in one objdump run, up to [`WINDOW`]
    bytes or its section's end. Returns, per start, its instructions in
    order."""
    blob = bytearray()
    placed = []  # (blob offset, real address, length)
    for start in starts:
        s = elf.section(start)
        length = min(WINDOW, s[0] + s[1] - start)
        blob += PADDING
        # Whole instructions, so the decoder meets the code in step:
        # `nop.n` is two bytes, `nop` three.
        blob += FILLER[(start - len(blob)) % 4]
        placed.append((len(blob), start, length))
        blob += elf.read(start, length)
    blob += PADDING
    objdump = os.environ.get("XTENSA_OBJDUMP", "xtensa-esp32s3-elf-objdump")
    with tempfile.NamedTemporaryFile(suffix=".bin") as f:
        f.write(blob)
        f.flush()
        out = subprocess.run(
            [objdump, "-D", "-b", "binary", "-m", "xtensa", f.name],
            check=True,
            capture_output=True,
            text=True,
        ).stdout
    decoded = {}
    for line in out.splitlines():
        if m := LINE.match(line):
            decoded[int(m.group(1), 16)] = (len(m.group(2)) // 2, m.group(3), m.group(4))
    result = {}
    for offset, start, length in placed:
        delta = start - offset
        instructions = []
        at = offset
        while at < offset + length and at in decoded:
            size, op, args = decoded[at]
            # The decoder prints bytes it cannot read as an instruction as
            # data, as it does the start of one the window cuts off. The
            # next round decodes from here again, with the whole window.
            if op.startswith(".") or at + size > offset + length:
                break
            operands = tuple(a.strip() for a in args.split(",")) if args else ()
            target = literal = None
            if (CALL.match(op) or op == "j" or BRANCH.match(op)) and (
                t := re.search(r"0x([0-9a-f]+)\s*$", args)
            ):
                # objdump wraps a target before the blob's start.
                target = (int(t.group(1), 16) + delta) & 0xFFFFFFFF
            elif op == "l32r" and (t := re.search(r"0x([0-9a-f]+)", args)):
                literal = elf.word((int(t.group(1), 16) + delta) & 0xFFFFFFFF)
            instructions.append(Instruction(at + delta, size, op, operands, target, literal))
            at += size
        result[start] = instructions
    return result


def straddles(starts: list, i: Instruction) -> bool:
    """Whether `i` runs across the start of a symbol in `starts`, sorted.

    Decoding that falls through a call that never returns, such as a panic,
    meets the padding before the next function and then that function's
    code out of step. What it decodes there is not code, and a call it seems
    to make would make a function start inside another. Only for the image:
    the ROM's symbols are not all where its code starts."""
    k = bisect.bisect_right(starts, i.address)
    return k < len(starts) and starts[k] < i.address + i.size


# A Rust symbol, mangled the legacy way or the v0 way.
RUST_SYMBOL = re.compile(r"_ZN.*17h[0-9a-f]{16}E|_R[0-9A-Za-z_]+")


def symbols(elf_path: str) -> list:
    """(address, size or None, kind, name, whether Rust, mangled name, type)
    for every defined symbol: `kind` as `nm` prints it, `type` as the ELF
    has it (`FUNC`, `OBJECT`, ...)."""
    nm = os.environ.get("XTENSA_NM", "xtensa-esp32s3-elf-nm")

    def listing(*flags):
        # In symbol table order, so that both listings line up.
        out = subprocess.run(
            [nm, *flags, "-f", "sysv", "-p", "--defined-only", elf_path],
            check=True,
            capture_output=True,
            text=True,
        ).stdout
        result = []
        for line in out.splitlines():
            parts = line.rsplit("|", 6)
            if len(parts) == 7 and re.fullmatch(r"[0-9a-f]+", parts[1].strip()):
                name, value, kind, kind_of, size = (p.strip() for p in parts[:5])
                result.append(
                    (int(value, 16), int(size, 16) if size else None, kind, name, kind_of)
                )
        return result

    demangled, mangled = listing("-C"), listing()
    assert [s[0] for s in demangled] == [s[0] for s in mangled]
    return [
        (a, size, kind, name, bool(RUST_SYMBOL.fullmatch(m[3])), m[3], kind_of)
        for (a, size, kind, name, kind_of), m in zip(demangled, mangled)
    ]


REMARK = re.compile(r"^Function:\s+(\S+)$")
SLOT = re.compile(
    r"Offset:\s+'(-?\d+)'\n\s+- String:\s+'\], Type: '\n\s+- Type:\s+(\w+)\n(?:.*\n){3}\s+- Size:\s+'(\d+)'"
)


def layouts(directory: str | None) -> dict:
    """Each Rust function's spill slots, by mangled name, from LLVM's
    `stack-frame-layout` remarks: (offset from the stack pointer the
    function was called with, size). Reads every remarks file under
    `directory`. A name that more than one function has is left out."""
    found, seen = {}, set()
    paths = (
        sorted(os.path.join(d, p) for d, _, ps in os.walk(directory) for p in ps)
        if directory
        else []
    )
    for path in paths:
        if not path.endswith(".yaml"):
            continue
        with open(path) as f:
            for document in f.read().split("\n--- ")[0:]:
                if "Pass:            stack-frame-layout" not in document:
                    continue
                name = next(
                    (m.group(1) for line in document.splitlines() if (m := REMARK.match(line))),
                    None,
                )
                if name is None:
                    continue
                if name in seen:
                    found.pop(name, None)
                    continue
                seen.add(name)
                found[name] = [
                    (int(o), int(s)) for o, kind, s in SLOT.findall(document) if kind == "Spill"
                ]
    return found


def successors_of(i: Instruction) -> list:
    nxt = [] if ENDS_BLOCK.match(i.op) else [i.address + i.size]
    if i.target is not None and (i.op == "j" or BRANCH.match(i.op)):
        nxt.append(i.target)
    return nxt


def load(image: str, rom: str, cells: list = (), remarks: str | None = None) -> dict:
    """The functions of the image and the ROM routines it calls, by address:
    demangled names are not unique. `cells` are (symbol, symbol) pairs: a
    word in RAM that holds the second one's address. `remarks` is the
    directory of the build's frame layout remarks, if any."""
    elf = Elf(image, rom)
    # The image's own symbols first: it names the ROM's entry points it links
    # against as absolute symbols.
    own = symbols(image)
    syms = own + [s for s in symbols(rom) if s[0] in ROM]

    def address_of(symbol):
        # The image's own symbol, where the ROM has one of the same name.
        found = {s[0] for s in own if s[3] == symbol} or {s[0] for s in syms if s[3] == symbol}
        if len(found) != 1:
            sys.exit(f"stack: {len(found)} symbols named {symbol}, where a cell needs one")
        return found.pop()

    held = {address_of(cell): address_of(holds) for cell, holds in cells}

    def constant(address):
        return held[address] if address in held else elf.constant(address)

    # A function starts 4-aligned, as a `callN` reaches it, or has a size; a
    # symbol at any other address labels a place inside one, as an
    # assembler's local label (`.HandleException`) does anywhere. Objects
    # such as tables can sit in code sections too.
    code_syms = sorted(
        (
            s
            for s in syms
            if s[2] in "tTwWaA"
            and s[6] != "OBJECT"
            and not (s[6] == "NOTYPE" and s[3].startswith("."))
            and elf.is_code(s[0])
            and (s[0] % 4 == 0 or s[1])
        ),
        key=lambda s: s[0],
    )
    names, sizes, foreign, aliases = {}, {}, set(), {}
    for a, size, _, name, rust, _, _ in code_syms:
        names.setdefault(a, name)
        aliases.setdefault(a, []).append(name)
        if size:
            sizes.setdefault(a, size)
        if not rust:
            foreign.add(a)
    # Spill slots, for the functions whose mangled name is theirs alone.
    homes = {}
    for a, _, _, _, _, mangled, _ in code_syms:
        homes.setdefault(mangled, set()).add(a)
    spills = {
        next(iter(homes[m])): slots
        for m, slots in layouts(remarks).items()
        if len(homes.get(m, ())) == 1
    }
    starts_sorted = sorted(names)

    def containing(address):
        """The function whose code holds `address`, or `address` itself."""
        k = bisect.bisect_right(starts_sorted, address) - 1
        if k >= 0 and starts_sorted[k] in entries and address < extent(starts_sorted[k]):
            return starts_sorted[k]
        return address

    def extent(address):
        """Where the function at `address` ends: its symbol's size, else the
        next symbol."""
        if address in sizes:
            return address + sizes[address]
        i = bisect.bisect_right(starts_sorted, address)
        s = elf.section(address)
        return min(
            starts_sorted[i] if i < len(starts_sorted) else address + WINDOW,
            s[0] + s[1] if s else address,
        )

    def owner(address):
        """The symbol `address` is under."""
        return starts_sorted[max(bisect.bisect_right(starts_sorted, address) - 1, 0)]

    # Recursive descent from every function of the image's own, following
    # control. The ROM is decoded only where the image reaches it.
    instructions = {}
    image_starts = [a for a in starts_sorted if a not in ROM]
    entries = set(image_starts)
    pending = set(image_starts)
    asked = set()
    # Functions with a `jx`, whose switch tables are read again whenever
    # more of the function is decoded, and each symbol's `l32r`s.
    switching = set()
    loads = {}
    while pending:
        batch = sorted(
            p for p in pending if p not in instructions and p not in asked and elf.is_code(p)
        )
        pending = set()
        if not batch:
            break
        asked |= set(batch)
        grown = set()
        for start, run in decode_round(elf, batch).items():
            last = None
            for i in run:
                if i.address in instructions or (
                    i.address not in ROM and straddles(starts_sorted, i)
                ):
                    last = None
                    break
                instructions[i.address] = i
                under = owner(i.address)
                grown.add(under)
                last = i
                if i.op == "jx":
                    switching.add(under)
                elif i.op == "l32r":
                    loads.setdefault(under, []).append(i)
                if i.target is not None:
                    pending.add(i.target)
                    if CALL.match(i.op):
                        entries.add(i.target)
                # A literal is decoded from only when a symbol says code
                # starts there: other words that fall among the code are
                # data.
                if i.literal is not None and i.literal in names:
                    pending.add(i.literal)
                if ENDS_BLOCK.match(i.op):
                    last = None
                    break
            if last is not None:
                pending.add(last.address + last.size)
        # Where a switch table may lead, once its jump is decoded.
        for start in switching & grown:
            pending |= (
                set(switch_table(elf, loads[start], start, extent(start))) - instructions.keys()
            )

    # A function whose address an `l32r` loads may be called through it.
    for i in list(instructions.values()):
        if i.literal is not None and i.literal in names and i.literal in instructions:
            entries.add(i.literal)

    functions = {}

    def build_function(start):
        end = extent(start)
        name = names.get(start)
        if name is None:
            k = bisect.bisect_right(starts_sorted, start) - 1
            name = (
                f"{names[starts_sorted[k]]}+{start - starts_sorted[k]:#x}"
                if k >= 0
                else f"{start:#x}"
            )
        body, successors, undecoded = {}, {}, set()
        jumps, tables = switch_tables(elf, loads.get(owner(start), []), start, end)
        anywhere = jumps + [word for words in tables.values() for word in words]
        work = [start]
        while work:
            a = work.pop()
            if a in body or a not in instructions:
                continue
            i = instructions[a]
            body[a] = i
            nxt = successors_of(i)
            if i.op == "jx":
                # Narrowed by the data flow where it knows the register.
                nxt += anywhere
            inside = [n for n in nxt if start <= n < end]
            successors[a] = [n for n in inside if n in instructions]
            work += successors[a]
            # What follows a call that does not return may be no code.
            undecoded |= {
                n
                for n in inside
                if n not in instructions
                and not (n == a + i.size and (CALL.match(i.op) or CALLX.match(i.op)))
            }
        # Code under a symbol any non-Rust name shares is not Rust's.
        f = Function(
            name,
            start,
            aliases=tuple(aliases.get(start, ())),
            rust=owner(start) not in foreign,
            spills=spills.get(start, []),
            undecoded=undecoded,
        )
        analyse(f, body, successors, constant, tables)
        # Control that leaves the function runs on in the code it reaches,
        # except after a call that ends it: the compiler puts nothing after
        # a call that does not return.
        for i in body.values():
            for n in successors_of(i):
                last_call = n == i.address + i.size and (CALL.match(i.op) or CALLX.match(i.op))
                if not start <= n < end and not last_call:
                    f.calls.add(n)
        return f

    for start in sorted(a for a in entries if a in instructions):
        functions[start] = build_function(start)
    # Control that leaves a function into the middle of another runs on in
    # that one: counted as a call to all of it, which only adds depth.
    for f in functions.values():
        f.calls = {c if c in functions else containing(c) for c in f.calls}

    # The functions a named object in memory holds, such as a table of
    # function pointers.
    objects = [
        (a, size, name)
        for a, size, _, name, _, _, kind in syms
        if size and (kind == "OBJECT" or a not in functions)
    ]

    def held_by(pattern):
        held = set()
        for a, size, name in objects:
            if pattern.search(name):
                held |= {
                    w
                    for at in range(a, a + size - 3, 4)
                    if (w := elf.word(at)) is not None and w in functions
                }
        return held

    image = Image(functions)
    image.held_by = held_by
    image.word = elf.word
    return image


class Image(dict):
    """The functions, by address, and `held_by(pattern)`: the functions the
    objects whose name matches hold; `word(address)`, a word of read-only
    memory."""

    def held_by(self, pattern) -> set:
        return set()

    def word(self, address: int) -> int | None:
        return None


def switch_tables(elf: Elf, loads: list, start: int, end: int) -> tuple:
    """Where a `jx` in the function may go: the addresses in it that an
    `l32r` of `loads` loads, as a jump too long for `j` does, and, by its
    address, each switch table one points at: its words, while they lead
    into the function."""
    jumps, starts = [], set()
    for i in loads:
        if not start <= i.address < end or i.literal is None:
            continue
        if elf.is_code(i.literal):
            if start <= i.literal < end:
                jumps.append(i.literal)
        else:
            starts.add(i.literal)
    tables = {}
    for table in starts:
        words, at = [], table
        while (word := elf.word(at)) is not None and start <= word < end:
            words.append(word)
            at += 4
            # A table ends where the next one the function loads begins.
            if at in starts:
                break
        if words:
            tables[table] = words
    return jumps, tables


def switch_table(elf: Elf, loads: list, start: int, end: int) -> list:
    """Everywhere a `jx` in the function may go."""
    jumps, tables = switch_tables(elf, loads, start, end)
    return jumps + [word for words in tables.values() for word in words]


# --- Report ---------------------------------------------------------------------


def report(functions: dict, resolutions: Resolutions) -> int:
    """Prints each root's bound, with the frames on its deepest path, and
    returns the whole stack's: the deepest task root's, with every interrupt
    root's on top, as they may nest. Exits with what has no bound."""
    failed = []
    tasks, interrupts = 0, 0
    for root in resolutions.roots:
        try:
            starts = [a for pattern in root["functions"] for a in named(functions, pattern)]
            if not starts:
                raise Unbounded([f"no function matches {root['functions']}"])
            depth, path = max(deepest(functions, resolutions, a) for a in starts)
        except Unbounded as e:
            failed.append((root["name"], e.args[0]))
            continue
        print(f"stack: {root['name']} {depth} bytes, through")
        for cost, label in path:
            print(f"  {cost:>6}  {label}")
        if root.get("interrupt"):
            interrupts += depth
        else:
            tasks = max(tasks, depth)
    if failed:
        for name, problems in failed:
            print(f"stack: {name} has no bound:", file=sys.stderr)
            for p in problems:
                print(f"  {p}", file=sys.stderr)
        sys.exit(1)
    print(f"stack: at most {tasks + interrupts} bytes, interrupts nested on top")
    return tasks + interrupts


# --- Self-test ------------------------------------------------------------------


def build(spec: dict, constants: dict) -> dict:
    """Functions from `{name: (address, [(op, operands, target or literal)],
    whether Rust)}`, three bytes an instruction, over read-only memory
    `{address: word}`."""
    functions = {}
    for name, (start, body, *rust) in spec.items():
        instructions = {}
        for n, (op, operands, extra) in enumerate(body):
            a = start + 3 * n
            literal = extra if op == "l32r" else None
            target = extra if op != "l32r" else None
            instructions[a] = Instruction(a, 3, op, tuple(operands), target, literal)
        successors = {
            a: [n for n in successors_of(i) if n in instructions] for a, i in instructions.items()
        }
        f = Function(name, start, rust=rust == [True])
        analyse(f, instructions, successors, constants.get)
        functions[start] = f
    return functions


def formatting_self_test() -> None:
    """`formatting_bound` on a chain of three implementations, each handing
    the next over by its address or by its vtable."""
    WRITE, A, B, C, D, E, VTABLE = 0x2100, 0x2000, 0x2200, 0x2300, 0x2400, 0x2500, 0x3C000200
    spec = {
        "<A as core::fmt::Display>::fmt": (
            A,
            [
                ("entry", ["a1", "32"], None),
                ("l32r", ["a8"], B),
                ("call8", [], WRITE),
                ("retw.n", [], None),
            ],
        ),
        "core::fmt::write": (WRITE, [("entry", ["a1", "64"], None), ("retw.n", [], None)]),
        "<B as core::fmt::Debug>::fmt": (
            B,
            [
                ("entry", ["a1", "48"], None),
                ("l32r", ["a9"], VTABLE),
                ("call8", [], WRITE),
                ("retw.n", [], None),
            ],
        ),
        "<C as core::fmt::Display>::fmt": (
            C,
            [("entry", ["a1", "32"], None), ("retw.n", [], None)],
        ),
    }
    # `drop_in_place` (none), size, alignment, `fmt`.
    constants = {VTABLE: 0, VTABLE + 4: 4, VTABLE + 8: 4, VTABLE + 12: C}
    functions = Image(build(spec, constants))
    functions.word = constants.get

    def own(a):
        return functions[a].frame + functions[a].adjust

    # The machinery's heaviest chain is `write`, 64; then each level its own
    # frame and that again, and the machinery once more at the top.
    assert formatting_bound(functions, set(), own) == 64 + (32 + 64) + (48 + 64) + (32 + 64)

    # Two implementations that hand each other over have no bound.
    spec = {
        "<D as core::fmt::Display>::fmt": (
            D,
            [("entry", ["a1", "32"], None), ("l32r", ["a8"], E), ("retw.n", [], None)],
        ),
        "<E as core::fmt::Display>::fmt": (
            E,
            [("entry", ["a1", "32"], None), ("l32r", ["a8"], D), ("retw.n", [], None)],
        ),
    }
    looping = Image(build(spec, {}))
    assert str(formatting_bound(looping, set(), lambda a: 32)).startswith(
        "recursion: formatting nests"
    )


def self_test() -> None:
    formatting_self_test()
    MAIN, LEAF, DEEP = 0x1000, 0x1100, 0x1200
    # A vtable in read-only memory, its first method `deep`.
    VTABLE = 0x3C000100
    functions = build(
        {
            "main": (
                MAIN,
                [
                    ("entry", ["a1", "48"], None),
                    ("call8", [], LEAF),
                    ("l32r", ["a8"], DEEP),
                    ("callx8", ["a8"], None),
                    ("retw.n", [], None),
                ],
            ),
            "leaf": (LEAF, [("entry", ["a1", "32"], None), ("retw.n", [], None)]),
            "deep": (
                DEEP,
                [("entry", ["a1", "0x100"], None), ("call8", [], LEAF), ("retw.n", [], None)],
            ),
            "pointer": (
                0x1300,
                [
                    ("entry", ["a1", "32"], None),
                    ("l32i", ["a8", "a2", "0"], None),
                    ("callx8", ["a8"], None),
                    ("retw.n", [], None),
                ],
            ),
            "vla": (
                0x1400,
                [
                    ("entry", ["a1", "64"], None),
                    ("sub", ["a8", "a1", "a9"], None),
                    ("movsp", ["a1", "a8"], None),
                    ("retw.n", [], None),
                ],
            ),
            # A frame too large for `entry`, reserved by a constant.
            "large": (
                0x1440,
                [
                    ("entry", ["a1", "32"], None),
                    ("l32r", ["a8"], 40000),
                    ("sub", ["a8", "a1", "a8"], None),
                    ("movsp", ["a1", "a8"], None),
                    ("retw.n", [], None),
                ],
            ),
            "grower": (
                0x1480,
                [("entry", ["a1", "32"], None), ("call8", [], 0x1400), ("retw.n", [], None)],
            ),
            "ping": (
                0x1500,
                [("entry", ["a1", "32"], None), ("call8", [], 0x1600), ("retw.n", [], None)],
            ),
            "pong": (
                0x1600,
                [("entry", ["a1", "48"], None), ("call8", [], 0x1500), ("retw.n", [], None)],
            ),
            "overwritten": (
                0x1800,
                [
                    ("entry", ["a1", "32"], None),
                    ("l32r", ["a8"], DEEP),
                    ("l32i", ["a8", "a2", "12"], None),
                    ("callx8", ["a8"], None),
                    ("retw.n", [], None),
                ],
            ),
            # Two paths into one call: one loads a literal, the other does not.
            "joined": (
                0x1900,
                [
                    ("entry", ["a1", "32"], None),
                    ("beqz", ["a2"], 0x190C),
                    ("l32r", ["a8"], DEEP),
                    ("j", [], 0x190F),
                    ("l32i", ["a8", "a3", "0"], None),
                    ("callx8", ["a8"], None),
                    ("retw.n", [], None),
                ],
            ),
            # Two paths into one call, each loading a literal.
            "shared": (
                0x1A00,
                [
                    ("entry", ["a1", "32"], None),
                    ("beqz", ["a2"], 0x1A0C),
                    ("l32r", ["a8"], DEEP),
                    ("j", [], 0x1A0F),
                    ("l32r", ["a8"], LEAF),
                    ("callx8", ["a8"], None),
                    ("retw.n", [], None),
                ],
            ),
            "spilled": (
                0x1B00,
                [
                    ("entry", ["a1", "32"], None),
                    ("l32r", ["a8"], DEEP),
                    ("s32i.n", ["a8", "a1", "12"], None),
                    ("l32i.n", ["a8", "a1", "12"], None),
                    ("callx8", ["a8"], None),
                    ("l32i.n", ["a9", "a1", "12"], None),
                    ("callx8", ["a9"], None),
                    ("retw.n", [], None),
                ],
            ),
            # The same, with an address in the frame passed to the first callee:
            # above the spill slot in C, then in Rust, then below it in Rust.
            **{
                name: (
                    address,
                    [
                        ("entry", ["a1", "32"], None),
                        ("l32r", ["a8"], DEEP),
                        ("s32i.n", ["a8", "a1", "12"], None),
                        ("addi", ["a10", "a1", passed], None),
                        ("l32i.n", ["a8", "a1", "12"], None),
                        ("callx8", ["a8"], None),
                        ("l32i.n", ["a9", "a1", "12"], None),
                        ("callx8", ["a9"], None),
                        ("retw.n", [], None),
                    ],
                    rust,
                )
                for name, address, passed, rust in (
                    ("escaped", 0x1C00, "16", False),
                    ("referenced", 0x1C80, "16", True),
                    ("reached", 0x1F00, "8", True),
                )
            },
            "vector": (
                0x1700,
                [("addmi", ["a1", "a1", "-256"], None), ("call0", [], LEAF), ("ret", [], None)],
            ),
            "virtual": (
                0x1D00,
                [
                    ("entry", ["a1", "32"], None),
                    ("l32r", ["a2"], VTABLE),
                    ("mov.n", ["a9", "a2"], None),
                    ("l32i", ["a8", "a9", "12"], None),
                    ("callx8", ["a8"], None),
                    ("retw.n", [], None),
                ],
            ),
            # A literal in a register the callee owns, which it may overwrite.
            "clobbered": (
                0x1E00,
                [
                    ("entry", ["a1", "32"], None),
                    ("l32r", ["a8"], DEEP),
                    ("call8", [], LEAF),
                    ("callx8", ["a8"], None),
                    ("retw.n", [], None),
                ],
            ),
        },
        {VTABLE + 12: DEEP},
    )
    none = Resolutions()

    def at(name):
        return named(functions, re.escape(name))[0]

    def fails(name, problem, resolutions=none):
        try:
            deepest(functions, resolutions, at(name))
        except Unbounded as e:
            assert any(p.startswith(problem) for p in e.args[0]), (name, e.args)
            return
        raise AssertionError(f"{name} must have no bound")

    # The narrow forms end blocks and branch like the wide ones.
    assert all(ENDS_BLOCK.match(op) for op in ("ret", "retw", "ret.n", "retw.n", "j", "jx"))
    assert all(BRANCH.match(op) for op in ("beqz", "beqz.n", "bnez.n", "bnei", "loopnez"))

    # A direct call and a call through a loaded literal both count.
    assert deepest(functions, none, at("main")) == (
        48 + 256 + 32,
        [(48, "main"), (256, "deep"), (32, "leaf")],
    )

    # A function pointer has no bound until resolved, then its targets count.
    fails("pointer", "indirect call in pointer at 0x1306")
    resolved = Resolutions(
        indirect=[(re.compile("^pointer$"), [re.compile("^deep$")], None, None, None)]
    )
    assert deepest(functions, resolved, at("pointer"))[0] == 32 + 256 + 32

    # A frame reserved by a constant counts like one `entry` reserves.
    assert deepest(functions, none, at("large"))[0] == 32 + 40000

    # Run-time growth needs a stated bound for all of it below an entry,
    # which then counts once.
    fails("vla", "run-time stack growth in vla")
    fails("grower", "run-time stack growth in vla")
    grows = Resolutions(growth=[(re.compile("grower"), 1000)])
    assert deepest(functions, grows, at("grower"))[0] == 32 + 1000 + 64

    # Recursion needs a stated depth, and then counts that many of the
    # cycle's largest frame.
    fails("ping", "recursion: ")
    recurses = Resolutions(recursion=[(re.compile("ping|pong"), 3)])
    assert deepest(functions, recurses, at("ping")) == (3 * 48, [(3 * 48, "pong ×3")])

    # A literal overwritten before the call, or one only some paths load, does
    # not resolve it; one every path loads resolves to all of them.
    fails("overwritten", "indirect call in overwritten")
    fails("joined", "indirect call in joined")
    assert deepest(functions, none, at("shared"))[0] == 32 + 256 + 32

    # A literal spilled to the frame and loaded back resolves, after a call
    # too; unless the callee may reach the slot: in C through any address
    # in the frame, in Rust through one at or below the slot.
    assert deepest(functions, none, at("spilled"))[0] == 32 + 256 + 32
    fails("escaped", "indirect call in escaped at 0x1c15")
    assert deepest(functions, none, at("referenced"))[0] == 32 + 256 + 32
    fails("reached", "indirect call in reached at 0x1f15")

    # A method read from a vtable nothing writes resolves, through a copy.
    assert deepest(functions, none, at("virtual"))[0] == 32 + 256 + 32

    # A register `call8` hands to the callee holds nothing known after it.
    fails("clobbered", "indirect call in clobbered")

    # A constant adjustment in assembly counts like a frame.
    assert deepest(functions, none, at("vector"))[0] == 256 + 32

    # An instruction the decoding window cuts off is decoded whole in the
    # next round, not as the byte that fits: 341 three-byte `nop`s, then
    # `s32i a11, a1, 192` across the window's end.
    code = bytes.fromhex("f02000") * 341 + bytes.fromhex("b26130") + bytes.fromhex("3df0") * 8
    elf = Elf.__new__(Elf)
    elf.sections, elf.starts = [(0x40000000, len(code), code, True, False)], [0x40000000]
    run = decode_round(elf, [0x40000000])[0x40000000]
    assert [i.op for i in run] == ["nop"] * 341, run[-1]
    assert decode_round(elf, [0x40000000 + 3 * 341])[0x40000000 + 3 * 341][0].op == "s32i"

    # Decoding stops at an instruction that runs into the next symbol: the
    # two padding bytes after a panic's call, read with the next function's
    # first byte.
    assert straddles([0x100, 0x10C], Instruction(0x10A, 3, "ill", (), None, None))
    assert not straddles([0x100, 0x10C], Instruction(0x109, 3, "nop", (), None, None))

    print("stack-depth: self-test passed")


def main() -> None:
    if sys.argv[1:] == ["--self-test"]:
        self_test()
        return
    args = sys.argv[1:]
    remarks = None
    if args[:1] == ["--remarks"] and len(args) > 1:
        remarks, args = args[1], args[2:]
    if len(args) < 3:
        sys.exit(__doc__)
    # The walk recurses along call chains, which run thousands deep.
    import threading

    sys.setrecursionlimit(1_000_000)
    threading.stack_size(1 << 29)
    outcome = []
    worker = threading.Thread(
        target=lambda: outcome.append(run(args[0], args[1], args[2:], remarks))
    )
    worker.start()
    worker.join()
    sys.exit(0 if outcome == [True] else 1)


def run(image: str, rom: str, paths: list, remarks: str | None) -> bool:
    try:
        resolutions = Resolutions.load(paths)
        report(load(image, rom, resolutions.cells, remarks), resolutions)
    except SystemExit as e:
        if isinstance(e.code, str):
            print(e.code, file=sys.stderr)
        return e.code in (0, None)
    return True


if __name__ == "__main__":
    main()
